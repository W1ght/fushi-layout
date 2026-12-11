//! CSS 样式解析、自定义属性（`var(--*)`）、`@font-face` 提取、选择器级联与计算值。
//!
//! 覆盖冒烟语料与查词弹窗核心子集，严格遵守 CSS 级联优先级（CSS Cascade 5 §6）：
//! UA 普通 < 作者普通（`@layer` 分层规则 < 未分层规则；同层按特异度与出现顺序） < 行内普通
//! < 作者 `!important`（未分层 < 后声明层 < 先声明层） < 行内 `!important` < UA `!important`。
//!
//! 对照矩阵的基准字号 / 行高不在引擎里写死优先级：调用方按参考端提取器实际的注入方式
//! （[`MatrixInjection`]）把同一段 CSS 交给本模块，由层叠规则自然决定谁覆盖谁。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::css_math::{eval_length_px, parse_cqw, LengthContext};
use crate::data_url::{
    is_data_url, is_remote_or_unsupported_scheme, parse_data_url, percent_decode_str,
};
use crate::dom::{DomTree, NodeId, NodeKind, StyleSource};
use crate::fonts::FontRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    ListItem,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Contents,
    Ruby,
    RubyText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStyleType {
    Disc,
    None,
    DisclosureClosed,
    DisclosureOpen,
    Circle,
    Square,
    Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStylePosition {
    Outside,
    Inside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Nowrap,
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
    /// main 的 `extract.mjs`（#22 / #28 合入后）：`adoptedStyleSheets` 注入
    /// `@layer __fl_matrix_base { :where(html) { ... } }`（作者来源、最早声明的层、特异度 0，不改 DOM）。
    Layer,
    /// #22 之前 main 版 `extract.mjs` 的写法：在 `<head>` 最前插入普通 `<style>`（作者来源、未分层、
    /// 出现顺序最早，DOM 里 `head` 多出一个子元素）。
    StyleElement,
    /// 不注入（根元素取 CSS 初始值）。
    None,
}

/// 经 `document.adoptedStyleSheets` 进入层叠的注入样式表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptedSheet {
    pub css: String,
    /// 参考端另在 `<head>` 首位用 `<style data-fl-matrix-layer-order>@layer <名字>;</style>` 声明的层
    /// （`docs/matrix-injection.md` §1）。引擎不改 DOM，改为在解析全部文档样式表之前先登记这个层，
    /// 使它成为序号 0、最早声明的层。
    pub predeclared_layer: Option<&'static str>,
}

impl MatrixInjection {
    /// `layer` 方式的矩阵基准层名（与 `conformance/reference/matrix_inject.mjs` 的 `MATRIX_LAYER` 一致）。
    pub const LAYER_NAME: &'static str = "__fl_matrix_base";

    /// 命令行取值：`layer` / `style-element` / `none`。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "layer" => Some(Self::Layer),
            "style-element" => Some(Self::StyleElement),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// 生成与提取器逐字一致的注入 CSS 文本（对齐 `conformance/reference/matrix_inject.mjs` 默认维度）。
    pub fn css(self, font_size_px: f64, line_height: &str) -> Option<String> {
        match self {
            Self::Layer => Some(format!(
                "@layer {layer} {{\n\
                 :where(html) {{ font-size: {font_size_px}px; line-height: {line_height}; }}\n\
                 :where(html[data-fl-flow=\"neutral\"]) {{ writing-mode: horizontal-tb; }}\n\
                 :where(:root) {{ --fl-bg: #ffffff; --fl-fg: #111111; --fl-muted: #595959; --fl-border: #d0d7de; --fl-accent: #1d4e89; }}\n\
                 :where(html:not([data-fl-theme=\"fixed\"]) body) {{ background-color: var(--fl-bg); color: var(--fl-fg); }}\n\
                 }}",
                layer = Self::LAYER_NAME
            )),
            Self::StyleElement => Some(format!(
                "html{{font-size:{font_size_px}px;line-height:{line_height}}}"
            )),
            Self::None => None,
        }
    }

    /// 经 `adoptedStyleSheets` 注入的部分：只有 `layer` 方式有，并带上需要预先登记的层名。
    pub fn adopted_sheet(self, font_size_px: f64, line_height: &str) -> Option<AdoptedSheet> {
        match self {
            Self::Layer => self.css(font_size_px, line_height).map(|css| AdoptedSheet {
                css,
                predeclared_layer: Some(Self::LAYER_NAME),
            }),
            Self::StyleElement | Self::None => None,
        }
    }

    /// 以 `<head>` 首位 `<style>` 元素注入的部分：只有 `style-element` 方式有。
    pub fn head_style_element(self, font_size_px: f64, line_height: &str) -> Option<String> {
        match self {
            Self::StyleElement => self.css(font_size_px, line_height),
            Self::Layer | Self::None => None,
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
    Cqw(f64),
}

/// CSS Sizing 3 `min-width` / `min-height`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MinSize {
    Auto,
    Px(f64),
    Percent(f64),
    Cqw(f64),
    MinContent,
    MaxContent,
}

/// CSS Sizing 3 `max-width` / `max-height`。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MaxSize {
    None,
    Px(f64),
    Percent(f64),
    Cqw(f64),
    MinContent,
    MaxContent,
}

/// CSS `<length-percentage>`（支持确定长度、百分比与含百分比的数学表达式）。
#[derive(Debug, Clone, PartialEq)]
pub enum LengthPercentage {
    Px(f64),
    Percent(f64),
    Expr { raw: String, ctx: LengthContext },
}

impl LengthPercentage {
    pub const ZERO: Self = Self::Px(0.0);

    /// 按参照尺寸求值为 CSS px（`percent_base` 为 `None` 时百分比按 0 处理）。
    pub fn resolve(&self, percent_base: Option<f64>) -> f64 {
        match self {
            Self::Px(v) => *v,
            Self::Percent(p) => percent_base.map_or(0.0, |b| b * p / 100.0),
            Self::Expr { raw, ctx } => {
                let eval_ctx = LengthContext {
                    percent_base: Some(percent_base.unwrap_or(0.0)),
                    ..*ctx
                };
                eval_length_px(raw, eval_ctx).unwrap_or(0.0)
            }
        }
    }
}

/// CSS Transforms 1 单个 2D 变换操作（保留列表顺序，以支持 `translate` 与 `scale` 组合）。
#[derive(Debug, Clone, PartialEq)]
pub enum TransformOp {
    Translate(LengthPercentage, LengthPercentage),
    Scale(f64, f64),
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

/// 单个元素的计算样式（ComputedStyle）。
#[derive(Debug, Clone)]
pub struct ComputedStyle {
    pub display: Display,
    pub box_sizing: BoxSizing,
    pub list_style_type: ListStyleType,
    pub list_style_position: ListStylePosition,
    pub white_space: WhiteSpace,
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
    pub letter_spacing: f64,
    pub word_spacing: f64,
    pub color: [u8; 4],
    pub background_color: [u8; 4],
    pub text_underline: bool,
    pub text_line_through: bool,
    pub width: LengthOrAuto,
    pub height: LengthOrAuto,
    pub min_width: MinSize,
    pub max_width: MaxSize,
    pub min_height: MinSize,
    pub max_height: MaxSize,
    pub margin: [f64; 4],       // top, right, bottom, left
    pub margin_auto: [bool; 4], // top, right, bottom, left 是否为 auto
    pub padding: [f64; 4],      // top, right, bottom, left
    pub border_width: [f64; 4], // top, right, bottom, left（量化后的计算宽度）
    border_raw_width: [f64; 4], // 未受 border-style:none 归零前的声明宽度
    border_style_visible: [bool; 4],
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
    pub order: i32,
    pub overflow_scroll_or_clip: bool,
    pub container_inline_size: bool,
    pub transform_origin: [LengthPercentage; 2],
    pub transforms: Vec<TransformOp>,
    pub custom_props: BTreeMap<String, String>,
}

impl ComputedStyle {
    fn root_default(base_font_size: f64, base_line_height: LineHeight) -> Self {
        Self {
            display: Display::Block,
            box_sizing: BoxSizing::ContentBox,
            list_style_type: ListStyleType::Disc,
            list_style_position: ListStylePosition::Outside,
            white_space: WhiteSpace::Normal,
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
            letter_spacing: 0.0,
            word_spacing: 0.0,
            color: [0, 0, 0, 255],
            background_color: [0, 0, 0, 0],
            text_underline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            height: LengthOrAuto::Auto,
            min_width: MinSize::Auto,
            max_width: MaxSize::None,
            min_height: MinSize::Auto,
            max_height: MaxSize::None,
            margin: [0.0; 4],
            margin_auto: [false; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_raw_width: [3.0; 4],
            border_style_visible: [false; 4],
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
            order: 0,
            overflow_scroll_or_clip: false,
            container_inline_size: false,
            transform_origin: [
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(50.0),
            ],
            transforms: Vec::new(),
            custom_props: BTreeMap::new(),
        }
    }

    fn inherit_from(parent: &ComputedStyle) -> Self {
        Self {
            display: Display::Inline,
            box_sizing: BoxSizing::ContentBox,
            list_style_type: parent.list_style_type,
            list_style_position: parent.list_style_position,
            white_space: parent.white_space,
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
            letter_spacing: parent.letter_spacing,
            word_spacing: parent.word_spacing,
            color: parent.color,
            background_color: [0, 0, 0, 0],
            text_underline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            height: LengthOrAuto::Auto,
            min_width: MinSize::Auto,
            max_width: MaxSize::None,
            min_height: MinSize::Auto,
            max_height: MaxSize::None,
            margin: [0.0; 4],
            margin_auto: [false; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_raw_width: [3.0; 4],
            border_style_visible: [false; 4],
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
            order: 0,
            overflow_scroll_or_clip: false,
            container_inline_size: false,
            transform_origin: [
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(50.0),
            ],
            transforms: Vec::new(),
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

/// 单条 CSS 声明（含是否携带 `!important`）。
#[derive(Debug, Clone)]
struct Declaration {
    key: String,
    value: String,
    important: bool,
}

#[derive(Debug, Clone)]
struct StyleRule {
    origin: Origin,
    /// 级联层序号（按层名首次出现顺序递增；未分层为 [`UNLAYERED`]）。
    layer: u32,
    order: usize,
    selector: Selector,
    decls: Vec<Declaration>,
}

#[derive(Debug, Clone)]
struct Selector {
    /// 复合选择器链（从左到右；相邻关系为后代、直接子代或兄弟）。
    parts: Vec<(Combinator, SimpleSelector)>,
    specificity: (u32, u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    None,
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Debug, Clone)]
enum AttrMatch {
    Exists,
    Equals(String),
    Includes(String),
    DashMatch(String),
    Prefix(String),
    Suffix(String),
    Substring(String),
}

#[derive(Debug, Clone)]
enum PseudoClass {
    Root,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    Empty,
    Disabled,
    Enabled,
    Lang(String),
    Where(Vec<Selector>),
    Is(Vec<Selector>),
    Not(Vec<Selector>),
    /// 静态无交互渲染下恒为假的交互状态伪类（`:hover` / `:active` / `:focus` 等）。
    Never,
}

#[derive(Debug, Clone, Default)]
struct SimpleSelector {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, AttrMatch)>,
    pseudos: Vec<PseudoClass>,
    unsupported: bool,
}

/// 一次级联计算里整棵树共用的输入（文档与求值 `vw` / `vh` 用的视口尺寸）。
#[derive(Clone, Copy)]
struct CascadeTree<'a> {
    dom: &'a DomTree,
    viewport_w: f64,
    viewport_h: f64,
}

/// 已解析的样式表集合（含收集到的 `@font-face` 与规则列表）。
pub struct StyleEngine {
    rules: Vec<StyleRule>,
    next_order: usize,
    layer_names: Vec<String>,
}

/// 按文档顺序解析 `<link>` 与 `<style>`，加载 `@font-face` 锁定字体并返回样式引擎。
///
/// `adopted` 对应 `document.adoptedStyleSheets`：作者来源，出现顺序排在全部文档样式表之后；
/// 它的 [`AdoptedSheet::predeclared_layer`] 在文档样式表之前登记为最早的层
/// （由 [`MatrixInjection::adopted_sheet`] 给出，见 `docs/matrix-injection.md`）。
pub fn load_document_styles(
    dom: &DomTree,
    base_dir: &Path,
    adopted: Option<&AdoptedSheet>,
    fonts: &mut FontRegistry,
) -> Result<StyleEngine, String> {
    let mut engine = StyleEngine {
        rules: Vec::new(),
        next_order: 0,
        layer_names: Vec::new(),
    };

    // 1. UA 默认样式表（对齐 Chromium html.css 核心块/行内/外边距/details/button 规则）。
    engine.parse_stylesheet(UA_STYLESHEET, Origin::Ua, UNLAYERED, base_dir, fonts);

    // docs/matrix-injection.md §1：参考端在 <head> 首位声明的注入层，先于作者全部层登记。
    if let Some(layer) = adopted.and_then(|a| a.predeclared_layer) {
        engine.layer_index(layer);
    }

    // 2. 文档样式表，严格按文档顺序（含 style-element 方式插入到 <head> 最前的 <style>）。
    for source in dom.stylesheet_sources() {
        match source {
            StyleSource::Link(href) => {
                if is_data_url(&href) {
                    // RFC 2397 + HTML Living Standard §4.2.4：解码 data: 样式表（标准模式需 text/css）。
                    if let Ok(data) = parse_data_url(&href) {
                        if data.media_type == "text/css" {
                            let css_text = data.decode_text();
                            engine.parse_stylesheet(
                                &css_text,
                                Origin::Author,
                                UNLAYERED,
                                base_dir,
                                fonts,
                            );
                        }
                    }
                    continue;
                }
                if is_remote_or_unsupported_scheme(&href) {
                    // 离线确定性：不发起网络请求，按 HTML §4.2.4 视为加载失败跳过。
                    continue;
                }
                let css_path = resolve_local_path(base_dir, &href);
                if let Ok(css_text) = fs::read_to_string(&css_path) {
                    let css_dir = css_path.parent().unwrap_or(base_dir);
                    engine.parse_stylesheet(&css_text, Origin::Author, UNLAYERED, css_dir, fonts);
                }
            }
            StyleSource::Inline(css_text) => {
                engine.parse_stylesheet(&css_text, Origin::Author, UNLAYERED, base_dir, fonts);
            }
        }
    }

    // 3. adoptedStyleSheets（排在文档样式表之后）。
    if let Some(sheet) = adopted {
        engine.parse_stylesheet(&sheet.css, Origin::Author, UNLAYERED, base_dir, fonts);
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
    ) {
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
            // 语句式 at 规则（`@layer a, b;`、`@import ...;`、`@charset ...;`）：以顶层 `;` 结束、没有块。
            if bytes[i] == b'@' {
                let semi = find_top_level_byte(&cleaned[i..], b';');
                let brace = find_top_level_byte(&cleaned[i..], b'{');
                if let Some(semi_pos) = semi {
                    if brace.is_none_or(|b| semi_pos < b) {
                        let stmt = cleaned[i..i + semi_pos].trim();
                        if let Some(names) = strip_prefix_ci(stmt, "@layer") {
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
            let Some(open) = find_top_level_byte(&cleaned[i..], b'{') else {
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
                load_font_face_rule(body, css_dir, fonts);
                continue;
            }
            if let Some(layer_name) = strip_prefix_ci(header, "@layer") {
                // 块式 `@layer name { ... }`：内部规则归入该层（每个匿名层各自独立）。
                let name = layer_name.trim();
                let idx = if name.is_empty() {
                    let anon = format!("__anon_{}", self.layer_names.len());
                    self.layer_index(&anon)
                } else {
                    self.layer_index(name)
                };
                self.parse_stylesheet(body, origin, idx, css_dir, fonts);
                continue;
            }
            if header.starts_with('@') {
                continue;
            }

            let decls = parse_declarations(body);
            if decls.is_empty() {
                continue;
            }
            for sel_str in split_top_level(header, b',') {
                let trimmed = sel_str.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let sel = parse_selector(trimmed);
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
    }

    /// 为整棵 DOM 树计算所有元素节点的 `ComputedStyle`（传入视口尺寸以求值 `vw` / `vh` / `clamp()`）。
    ///
    /// 根元素从 CSS 初始值出发（`font-size: medium` = 16px、`line-height: normal`）；
    /// 矩阵基准值只经由注入的样式表参与层叠。
    pub fn compute_tree_with_viewport(
        &self,
        dom: &DomTree,
        viewport_w: f64,
        viewport_h: f64,
    ) -> BTreeMap<NodeId, ComputedStyle> {
        let mut styles: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
        if let Some(root) = dom.document_element() {
            let root_style = ComputedStyle::root_default(INITIAL_FONT_SIZE_PX, LineHeight::Normal);
            let tree = CascadeTree {
                dom,
                viewport_w,
                viewport_h,
            };
            self.compute_node(&tree, root, &root_style, INITIAL_FONT_SIZE_PX, &mut styles);
        }
        styles
    }

    fn compute_node(
        &self,
        tree: &CascadeTree<'_>,
        id: NodeId,
        parent_style: &ComputedStyle,
        root_font_size: f64,
        out: &mut BTreeMap<NodeId, ComputedStyle>,
    ) {
        let CascadeTree {
            dom,
            viewport_w,
            viewport_h,
        } = *tree;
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

        // CSS Cascade 5 §6：每条声明独立按 (priority_band, layer_rank, specificity, order, decl_idx) 排序。
        // priority_band：0=UA普通, 1=作者普通, 2=行内普通, 3=作者!important, 4=行内!important, 5=UA!important。
        type DeclKey = (u8, u32, (u32, u32, u32), usize, usize);
        let mut decl_stream: Vec<(DeclKey, &str, &str)> = Vec::new();
        for rule in &self.rules {
            if matches_selector(dom, id, &rule.selector) {
                for (di, d) in rule.decls.iter().enumerate() {
                    let (band, layer_rank) = match (rule.origin, d.important) {
                        (Origin::Ua, false) => (0u8, rule.layer),
                        (Origin::Author, false) => (1u8, rule.layer),
                        (Origin::Author, true) => (3u8, u32::MAX - rule.layer),
                        (Origin::Ua, true) => (5u8, u32::MAX - rule.layer),
                    };
                    decl_stream.push((
                        (band, layer_rank, rule.selector.specificity, rule.order, di),
                        d.key.as_str(),
                        d.value.as_str(),
                    ));
                }
            }
        }
        let inline_decls = dom
            .attr(id, "style")
            .map(parse_declarations)
            .unwrap_or_default();
        for (di, d) in inline_decls.iter().enumerate() {
            let band = if d.important { 4u8 } else { 2u8 };
            decl_stream.push((
                (band, UNLAYERED, (0, 0, 0), usize::MAX, di),
                d.key.as_str(),
                d.value.as_str(),
            ));
        }
        decl_stream.sort_by_key(|&(key, _, _)| key);

        // 第一遍：收集本节点声明的自定义属性 `--*`，按 CSS Variables 1 §2 递归解析相互引用。
        let mut own_raw_vars: BTreeMap<String, String> = BTreeMap::new();
        for &(_, k, v) in &decl_stream {
            if k.starts_with("--") {
                own_raw_vars.insert(k.to_owned(), v.to_owned());
            }
        }
        if !own_raw_vars.is_empty() {
            let inherited_vars = style.custom_props.clone();
            let mut resolved_cache: BTreeMap<String, String> = BTreeMap::new();
            let keys: Vec<String> = own_raw_vars.keys().cloned().collect();
            for key in keys {
                let mut visiting: BTreeSet<String> = BTreeSet::new();
                if let Some(val) = resolve_custom_prop(
                    &key,
                    &own_raw_vars,
                    &inherited_vars,
                    &mut resolved_cache,
                    &mut visiting,
                ) {
                    style.custom_props.insert(key, val);
                }
            }
        }

        // 第二遍：先应用 `font-size`、`writing-mode`、`direction`，使后续 `em` 与逻辑属性基于最终值计算。
        let parent_fs = parent_style.font_size;
        let early_ctx = LengthContext {
            em: parent_fs,
            root_fs: root_font_size,
            viewport_w,
            viewport_h,
            percent_base: None,
        };
        for &(_, k, raw_v) in &decl_stream {
            match k {
                "font-size" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    let t = resolved.trim();
                    if t.eq_ignore_ascii_case("inherit") {
                        style.font_size = parent_fs;
                    } else if let Some(px) = parse_font_size(t, parent_fs, early_ctx) {
                        style.font_size = px;
                    }
                }
                "writing-mode" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    style.writing_mode = match resolved.trim().to_ascii_lowercase().as_str() {
                        "horizontal-tb" => WritingMode::HorizontalTb,
                        "vertical-rl" => WritingMode::VerticalRl,
                        "vertical-lr" => WritingMode::VerticalLr,
                        "inherit" => parent_style.writing_mode,
                        _ => style.writing_mode,
                    };
                }
                "direction" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    let val = resolved.trim();
                    if val.eq_ignore_ascii_case("rtl") {
                        style.direction = Direction::Rtl;
                    } else if val.eq_ignore_ascii_case("ltr") {
                        style.direction = Direction::Ltr;
                    } else if val.eq_ignore_ascii_case("inherit") {
                        style.direction = parent_style.direction;
                    }
                }
                _ => {}
            }
        }

        let cur_root_fs = if is_root {
            style.font_size
        } else {
            root_font_size
        };
        let len_ctx = LengthContext {
            em: style.font_size,
            root_fs: cur_root_fs,
            viewport_w,
            viewport_h,
            percent_base: None,
        };

        // 第三遍：应用全部其余 CSS 声明。
        for &(_, k, raw_v) in &decl_stream {
            if !matches!(k, "font-size" | "writing-mode" | "direction") && !k.starts_with("--") {
                let resolved = resolve_vars(raw_v, &style.custom_props);
                apply_declaration(&mut style, parent_style, k, &resolved, len_ctx);
            }
        }

        // CSS Backgrounds 3 §3.3：border-style 为 none/hidden 时 border-width 计算值为 0；
        // 对齐 Blink `LayoutUnit(float)`：盒模型确定长度按 1/64 CSS px 截断量化。
        let quantize = |v: f64| (v * 64.0).trunc() / 64.0;
        for edge in &mut style.margin {
            *edge = quantize(*edge);
        }
        for edge in &mut style.padding {
            *edge = quantize(*edge);
        }
        for i in 0..4 {
            let w = if style.border_style_visible[i] {
                style.border_raw_width[i].max(0.0)
            } else {
                0.0
            };
            style.border_width[i] = quantize(w);
        }
        if let LengthOrAuto::Px(ref mut v) = style.width {
            *v = quantize(*v);
        }
        if let LengthOrAuto::Px(ref mut v) = style.height {
            *v = quantize(*v);
        }
        if let LengthOrAuto::Px(ref mut v) = style.flex_basis {
            *v = quantize(*v);
        }
        if let MinSize::Px(ref mut v) = style.min_width {
            *v = quantize(*v);
        }
        if let MinSize::Px(ref mut v) = style.min_height {
            *v = quantize(*v);
        }
        if let MaxSize::Px(ref mut v) = style.max_width {
            *v = quantize(*v);
        }
        if let MaxSize::Px(ref mut v) = style.max_height {
            *v = quantize(*v);
        }
        style.gap = quantize(style.gap);
        style.row_gap = quantize(style.row_gap);

        out.insert(id, style.clone());
        for &child in &dom.node(id).children {
            if matches!(dom.node(child).kind, NodeKind::Element { .. }) {
                self.compute_node(tree, child, &style, cur_root_fs, out);
            }
        }
    }
}

/// 按 CSS Fonts 4 §4.3 / §4.5 解析单个 `@font-face` 规则：
/// 依次尝试 `src` 列表中的各个 `url(...)` 候选源，遇到远程 URL、文件缺失或不支持格式时跳过
/// 并尝试下一个源；全部失败时视为该 face 不可用（不注册、不覆盖已有面、不中断文档渲染）。
fn load_font_face_rule(body: &str, css_dir: &Path, fonts: &mut FontRegistry) {
    let decls = parse_declarations(body);
    let mut family: Option<String> = None;
    let mut src_val: Option<String> = None;
    for d in decls {
        if d.key == "font-family" {
            let unq = unquote(&d.value);
            if !unq.is_empty() {
                family = Some(unq.to_owned());
            }
        } else if d.key == "src" {
            src_val = Some(d.value);
        }
    }
    let (Some(fam), Some(src)) = (family, src_val) else {
        return;
    };
    for url in extract_src_urls(&src) {
        if is_data_url(&url) {
            if let Ok(data) = parse_data_url(&url) {
                if fonts.load_bytes(&fam, data.bytes).is_ok() {
                    return;
                }
            }
            continue;
        }
        if is_remote_or_unsupported_scheme(&url) {
            continue;
        }
        let font_path = resolve_local_path(css_dir, &url);
        if fonts.load_file(&fam, &font_path).is_ok() {
            return;
        }
    }
}

/// CSS `font-size` 初始值 `medium`（Chromium 默认 16px）。
const INITIAL_FONT_SIZE_PX: f64 = 16.0;

/// Chromium UA 默认样式表核心子集（对齐 HTML Living Standard §15.3 / §15.5 与 Chromium html.css）。
const UA_STYLESHEET: &str = r#"
head, title, meta, link, style, script, template, noscript, rp { display: none; }
html, body, div, p, ul, ol, h1, h2, h3, h4, h5, h6, section, article, main, header, footer, blockquote, pre, details, summary, hr, figure, figcaption, dl, dt, dd, nav, aside { display: block; }
li { display: list-item; }
details > summary:first-of-type { display: list-item; list-style-type: disclosure-closed; list-style-position: inside; }
details[open] > summary:first-of-type { list-style-type: disclosure-open; }
/* HTML §15.3.10 Form controls 与 Chromium html.css：表单控件把 letter-spacing / word-spacing /
   text-transform / text-indent 重置为初始值，不从祖先继承（引擎尚未实现 text-indent，先照 html.css 写上）。 */
button { display: inline-block; box-sizing: border-box; padding: 1px 6px; border: 2px outset; text-align: center; text-indent: 0; letter-spacing: normal; word-spacing: normal; text-transform: none; font-size: 13.333333px; font-weight: 400; line-height: normal; }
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

fn block_start_idx(wm: WritingMode) -> usize {
    match wm {
        WritingMode::HorizontalTb => 0,
        WritingMode::VerticalRl => 1,
        WritingMode::VerticalLr => 3,
    }
}

fn block_end_idx(wm: WritingMode) -> usize {
    match wm {
        WritingMode::HorizontalTb => 2,
        WritingMode::VerticalRl => 3,
        WritingMode::VerticalLr => 1,
    }
}

fn inline_start_idx(wm: WritingMode, dir: Direction) -> usize {
    match wm {
        WritingMode::HorizontalTb => {
            if dir == Direction::Rtl {
                1
            } else {
                3
            }
        }
        WritingMode::VerticalRl | WritingMode::VerticalLr => 0,
    }
}

fn inline_end_idx(wm: WritingMode, dir: Direction) -> usize {
    match wm {
        WritingMode::HorizontalTb => {
            if dir == Direction::Rtl {
                3
            } else {
                1
            }
        }
        WritingMode::VerticalRl | WritingMode::VerticalLr => 2,
    }
}

/// 把一条已解析 `var()` 的声明应用到计算样式上：按属性类别分派给下面的 `apply_*_declaration`，
/// 返回引擎是否支持该属性（不支持的属性直接忽略）。
fn apply_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
    ctx: LengthContext,
) -> bool {
    let val = value.trim();
    apply_display_declaration(style, parent, key, val)
        || apply_writing_and_font_declaration(style, parent, key, val, ctx)
        || apply_text_declaration(style, parent, key, val, ctx)
        || apply_color_declaration(style, parent, key, val)
        || apply_sizing_declaration(style, key, val, ctx)
        || apply_margin_padding_declaration(style, key, val, ctx)
        || apply_border_declaration(style, key, val, ctx)
        || apply_flex_declaration(style, key, val, ctx)
        || apply_overflow_and_transform_declaration(style, key, val, ctx)
}

/// `display`、`box-sizing` 与列表标记（CSS Display 3、CSS Box Sizing 3、CSS Lists 3）。返回 `key` 是否属于本类。
fn apply_display_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    match key {
        "display" => {
            style.display = match val.to_ascii_lowercase().as_str() {
                "none" => Display::None,
                "block" | "flow-root" => Display::Block,
                "list-item" => Display::ListItem,
                "inline" => Display::Inline,
                "inline-block" => Display::InlineBlock,
                "flex" => Display::Flex,
                "inline-flex" => Display::InlineFlex,
                "contents" => Display::Contents,
                "ruby" => Display::Ruby,
                "ruby-text" => Display::RubyText,
                _ => style.display,
            };
        }
        "box-sizing" => {
            style.box_sizing = match val.to_ascii_lowercase().as_str() {
                "border-box" => BoxSizing::BorderBox,
                "content-box" => BoxSizing::ContentBox,
                _ => style.box_sizing,
            };
        }
        "list-style" => {
            let lower = val.to_ascii_lowercase();
            for tok in split_top_level_ws(&lower) {
                if let Some(t) = parse_list_style_type(tok) {
                    style.list_style_type = t;
                } else if let Some(p) = parse_list_style_position(tok) {
                    style.list_style_position = p;
                }
            }
        }
        "list-style-type" => {
            if let Some(t) = parse_list_style_type(val) {
                style.list_style_type = t;
            } else if val.eq_ignore_ascii_case("inherit") {
                style.list_style_type = parent.list_style_type;
            }
        }
        "list-style-position" => {
            if let Some(p) = parse_list_style_position(val) {
                style.list_style_position = p;
            } else if val.eq_ignore_ascii_case("inherit") {
                style.list_style_position = parent.list_style_position;
            }
        }
        _ => return false,
    }
    true
}

/// 书写模式、方向与字体（CSS Writing Modes 4、CSS Fonts 4、CSS Inline 3 `line-height`）。返回 `key` 是否属于本类。
fn apply_writing_and_font_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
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
            if val.eq_ignore_ascii_case("inherit") {
                style.font_family = parent.font_family.clone();
                return true;
            }
            let stack: Vec<String> = split_top_level(val, b',')
                .into_iter()
                .map(|s| unquote(s).to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if !stack.is_empty() {
                style.font_family = stack;
            }
        }
        "font-weight" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.font_weight = parent.font_weight;
            } else if val.eq_ignore_ascii_case("bold") {
                style.font_weight = 700;
            } else if val.eq_ignore_ascii_case("normal") {
                style.font_weight = 400;
            } else if let Ok(n) = val.parse::<u16>() {
                style.font_weight = n.clamp(100, 900);
            }
        }
        "line-height" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.line_height = parent.line_height;
            } else if let Some(lh) = parse_line_height(val, ctx) {
                style.line_height = lh;
            }
        }
        _ => return false,
    }
    true
}

/// 文本排版（CSS Text 3/4、CSS Text Decoration 3、CSS Ruby 1）。返回 `key` 是否属于本类。
fn apply_text_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "white-space" => {
            style.white_space = match val.to_ascii_lowercase().as_str() {
                "normal" => WhiteSpace::Normal,
                "nowrap" => WhiteSpace::Nowrap,
                "inherit" => parent.white_space,
                _ => style.white_space,
            };
        }
        "text-wrap-mode" => {
            if val.eq_ignore_ascii_case("nowrap") {
                style.white_space = WhiteSpace::Nowrap;
            } else if val.eq_ignore_ascii_case("wrap") {
                style.white_space = WhiteSpace::Normal;
            }
        }
        "text-align" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.text_align = parent.text_align;
            } else if let Some(a) = parse_text_align(val) {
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
                "none" | "initial" => TextTransform::None,
                "uppercase" => TextTransform::Uppercase,
                "lowercase" => TextTransform::Lowercase,
                "capitalize" => TextTransform::Capitalize,
                "inherit" => parent.text_transform,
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
        "letter-spacing" => {
            if val.eq_ignore_ascii_case("normal") || val.eq_ignore_ascii_case("initial") {
                style.letter_spacing = 0.0;
            } else if val.eq_ignore_ascii_case("inherit") {
                style.letter_spacing = parent.letter_spacing;
            } else if let Some(px) = eval_length_px(val, ctx) {
                style.letter_spacing = px;
            }
        }
        "word-spacing" => {
            if val.eq_ignore_ascii_case("normal") || val.eq_ignore_ascii_case("initial") {
                style.word_spacing = 0.0;
            } else if val.eq_ignore_ascii_case("inherit") {
                style.word_spacing = parent.word_spacing;
            } else if let Some(px) = eval_length_px(val, ctx) {
                style.word_spacing = px;
            }
        }
        "text-decoration" | "text-decoration-line" => {
            let lower = val.to_ascii_lowercase();
            if lower == "none" {
                style.text_underline = false;
                style.text_line_through = false;
            } else {
                if lower.contains("underline") {
                    style.text_underline = true;
                }
                if lower.contains("line-through") {
                    style.text_line_through = true;
                }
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
        _ => return false,
    }
    true
}

/// 颜色与背景色（CSS Color 4、CSS Backgrounds 3）。返回 `key` 是否属于本类。
fn apply_color_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    match key {
        "color" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.color = parent.color;
            } else if let Some(c) = parse_color(val) {
                style.color = c;
            }
        }
        "background" | "background-color" => {
            if let Some(c) = parse_color(val) {
                style.background_color = c;
            }
        }
        _ => return false,
    }
    true
}

/// 尺寸与最小 / 最大尺寸，含逻辑属性（CSS Sizing 3、CSS Logical 1）。返回 `key` 是否属于本类。
fn apply_sizing_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "width" => {
            if let Some(l) = parse_length_or_auto(val, ctx) {
                style.width = l;
            }
        }
        "height" => {
            if let Some(l) = parse_length_or_auto(val, ctx) {
                style.height = l;
            }
        }
        "inline-size" => {
            if let Some(l) = parse_length_or_auto(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.width = l;
                } else {
                    style.height = l;
                }
            }
        }
        "block-size" => {
            if let Some(l) = parse_length_or_auto(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.height = l;
                } else {
                    style.width = l;
                }
            }
        }
        "min-width" => {
            if let Some(l) = parse_min_size(val, ctx) {
                style.min_width = l;
            }
        }
        "max-width" => {
            if let Some(l) = parse_max_size(val, ctx) {
                style.max_width = l;
            }
        }
        "min-height" => {
            if let Some(l) = parse_min_size(val, ctx) {
                style.min_height = l;
            }
        }
        "max-height" => {
            if let Some(l) = parse_max_size(val, ctx) {
                style.max_height = l;
            }
        }
        "min-inline-size" => {
            if let Some(l) = parse_min_size(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.min_width = l;
                } else {
                    style.min_height = l;
                }
            }
        }
        "max-inline-size" => {
            if let Some(l) = parse_max_size(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.max_width = l;
                } else {
                    style.max_height = l;
                }
            }
        }
        "min-block-size" => {
            if let Some(l) = parse_min_size(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.min_height = l;
                } else {
                    style.min_width = l;
                }
            }
        }
        "max-block-size" => {
            if let Some(l) = parse_max_size(val, ctx) {
                if style.writing_mode == WritingMode::HorizontalTb {
                    style.max_height = l;
                } else {
                    style.max_width = l;
                }
            }
        }
        _ => return false,
    }
    true
}

/// 外边距与内边距，含逻辑属性（CSS Box 3、CSS Logical 1）。返回 `key` 是否属于本类。
fn apply_margin_padding_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "margin" => {
            if let Some((edges, autos)) = parse_margin_edges(val, ctx) {
                style.margin = edges;
                style.margin_auto = autos;
            }
        }
        "margin-top" => apply_margin_side(style, 0, val, ctx),
        "margin-right" => apply_margin_side(style, 1, val, ctx),
        "margin-bottom" => apply_margin_side(style, 2, val, ctx),
        "margin-left" => apply_margin_side(style, 3, val, ctx),
        "margin-block" => {
            let toks = split_top_level_ws(val);
            if let Some(&first) = toks.first() {
                let second = toks.get(1).copied().unwrap_or(first);
                let s = block_start_idx(style.writing_mode);
                let e = block_end_idx(style.writing_mode);
                apply_margin_side(style, s, first, ctx);
                apply_margin_side(style, e, second, ctx);
            }
        }
        "margin-inline" => {
            let toks = split_top_level_ws(val);
            if let Some(&first) = toks.first() {
                let second = toks.get(1).copied().unwrap_or(first);
                let s = inline_start_idx(style.writing_mode, style.direction);
                let e = inline_end_idx(style.writing_mode, style.direction);
                apply_margin_side(style, s, first, ctx);
                apply_margin_side(style, e, second, ctx);
            }
        }
        "margin-block-start" => {
            let idx = block_start_idx(style.writing_mode);
            apply_margin_side(style, idx, val, ctx);
        }
        "margin-block-end" => {
            let idx = block_end_idx(style.writing_mode);
            apply_margin_side(style, idx, val, ctx);
        }
        "margin-inline-start" => {
            let idx = inline_start_idx(style.writing_mode, style.direction);
            apply_margin_side(style, idx, val, ctx);
        }
        "margin-inline-end" => {
            let idx = inline_end_idx(style.writing_mode, style.direction);
            apply_margin_side(style, idx, val, ctx);
        }
        "padding" => {
            if let Some(edges) = parse_box_edges(val, ctx) {
                style.padding = edges;
            }
        }
        "padding-top" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[0] = px.max(0.0);
            }
        }
        "padding-right" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[1] = px.max(0.0);
            }
        }
        "padding-bottom" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[2] = px.max(0.0);
            }
        }
        "padding-left" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[3] = px.max(0.0);
            }
        }
        "padding-block" => {
            let toks = split_top_level_ws(val);
            if let Some(s_px) = toks.first().and_then(|t| eval_length_px(t, ctx)) {
                let e_px = toks
                    .get(1)
                    .and_then(|t| eval_length_px(t, ctx))
                    .unwrap_or(s_px);
                style.padding[block_start_idx(style.writing_mode)] = s_px.max(0.0);
                style.padding[block_end_idx(style.writing_mode)] = e_px.max(0.0);
            }
        }
        "padding-inline" => {
            let toks = split_top_level_ws(val);
            if let Some(s_px) = toks.first().and_then(|t| eval_length_px(t, ctx)) {
                let e_px = toks
                    .get(1)
                    .and_then(|t| eval_length_px(t, ctx))
                    .unwrap_or(s_px);
                style.padding[inline_start_idx(style.writing_mode, style.direction)] =
                    s_px.max(0.0);
                style.padding[inline_end_idx(style.writing_mode, style.direction)] = e_px.max(0.0);
            }
        }
        "padding-block-start" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[block_start_idx(style.writing_mode)] = px.max(0.0);
            }
        }
        "padding-block-end" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[block_end_idx(style.writing_mode)] = px.max(0.0);
            }
        }
        "padding-inline-start" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[inline_start_idx(style.writing_mode, style.direction)] = px.max(0.0);
            }
        }
        "padding-inline-end" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[inline_end_idx(style.writing_mode, style.direction)] = px.max(0.0);
            }
        }
        _ => return false,
    }
    true
}

/// 边框宽度 / 样式 / 颜色简写与逐边属性（CSS Backgrounds 3、CSS Logical 1）。返回 `key` 是否属于本类。
fn apply_border_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "border" => apply_border_shorthand(style, &[0, 1, 2, 3], val, ctx),
        "border-top" => apply_border_shorthand(style, &[0], val, ctx),
        "border-right" => apply_border_shorthand(style, &[1], val, ctx),
        "border-bottom" => apply_border_shorthand(style, &[2], val, ctx),
        "border-left" => apply_border_shorthand(style, &[3], val, ctx),
        "border-block-start" => {
            let idx = block_start_idx(style.writing_mode);
            apply_border_shorthand(style, &[idx], val, ctx);
        }
        "border-block-end" => {
            let idx = block_end_idx(style.writing_mode);
            apply_border_shorthand(style, &[idx], val, ctx);
        }
        "border-inline-start" => {
            let idx = inline_start_idx(style.writing_mode, style.direction);
            apply_border_shorthand(style, &[idx], val, ctx);
        }
        "border-inline-end" => {
            let idx = inline_end_idx(style.writing_mode, style.direction);
            apply_border_shorthand(style, &[idx], val, ctx);
        }
        "border-width" => {
            let parts: Vec<f64> = split_top_level_ws(val)
                .into_iter()
                .filter_map(|t| parse_border_width_token(t, ctx))
                .collect();
            let edges = match parts.as_slice() {
                [a] => Some([*a, *a, *a, *a]),
                [v, h] => Some([*v, *h, *v, *h]),
                [t, h, b] => Some([*t, *h, *b, *h]),
                [t, r, b, l] => Some([*t, *r, *b, *l]),
                _ => None,
            };
            if let Some(e) = edges {
                style.border_raw_width = e;
            }
        }
        "border-top-width" => apply_border_width_side(style, 0, val, ctx),
        "border-right-width" => apply_border_width_side(style, 1, val, ctx),
        "border-bottom-width" => apply_border_width_side(style, 2, val, ctx),
        "border-left-width" => apply_border_width_side(style, 3, val, ctx),
        "border-block-start-width" => {
            apply_border_width_side(style, block_start_idx(style.writing_mode), val, ctx);
        }
        "border-block-end-width" => {
            apply_border_width_side(style, block_end_idx(style.writing_mode), val, ctx);
        }
        "border-inline-start-width" => {
            let idx = inline_start_idx(style.writing_mode, style.direction);
            apply_border_width_side(style, idx, val, ctx);
        }
        "border-inline-end-width" => {
            let idx = inline_end_idx(style.writing_mode, style.direction);
            apply_border_width_side(style, idx, val, ctx);
        }
        "border-style" => {
            let parts: Vec<bool> = split_top_level_ws(val)
                .into_iter()
                .filter_map(parse_border_style_visible)
                .collect();
            let edges = match parts.as_slice() {
                [a] => Some([*a, *a, *a, *a]),
                [v, h] => Some([*v, *h, *v, *h]),
                [t, h, b] => Some([*t, *h, *b, *h]),
                [t, r, b, l] => Some([*t, *r, *b, *l]),
                _ => None,
            };
            if let Some(e) = edges {
                style.border_style_visible = e;
            }
        }
        "border-top-style" => apply_border_style_side(style, 0, val),
        "border-right-style" => apply_border_style_side(style, 1, val),
        "border-bottom-style" => apply_border_style_side(style, 2, val),
        "border-left-style" => apply_border_style_side(style, 3, val),
        "border-block-start-style" => {
            apply_border_style_side(style, block_start_idx(style.writing_mode), val);
        }
        "border-block-end-style" => {
            apply_border_style_side(style, block_end_idx(style.writing_mode), val);
        }
        "border-inline-start-style" => {
            let idx = inline_start_idx(style.writing_mode, style.direction);
            apply_border_style_side(style, idx, val);
        }
        "border-inline-end-style" => {
            let idx = inline_end_idx(style.writing_mode, style.direction);
            apply_border_style_side(style, idx, val);
        }
        "border-color" => {
            if let Some(c) = parse_color(val) {
                style.border_color = c;
            }
        }
        _ => return false,
    }
    true
}

/// Flex 布局与间距（CSS Flexbox 1、CSS Box Alignment 3）。返回 `key` 是否属于本类。
fn apply_flex_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "gap" => {
            // `gap: <row-gap> <column-gap>?`
            let parts = split_top_level_ws(val);
            if let Some(row) = parts.first().and_then(|t| eval_length_px(t, ctx)) {
                let col = parts
                    .get(1)
                    .and_then(|t| eval_length_px(t, ctx))
                    .unwrap_or(row);
                style.row_gap = row.max(0.0);
                style.gap = col.max(0.0);
            }
        }
        "column-gap" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.gap = px.max(0.0);
            }
        }
        "row-gap" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.row_gap = px.max(0.0);
            }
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
        "flex-wrap" => match val.to_ascii_lowercase().as_str() {
            "nowrap" => style.flex_wrap = false,
            "wrap" => style.flex_wrap = true,
            _ => {}
        },
        "flex-flow" => {
            for tok in split_top_level_ws(val) {
                match tok.to_ascii_lowercase().as_str() {
                    "row" => style.flex_direction = FlexDirection::Row,
                    "row-reverse" => style.flex_direction = FlexDirection::RowReverse,
                    "column" => style.flex_direction = FlexDirection::Column,
                    "column-reverse" => style.flex_direction = FlexDirection::ColumnReverse,
                    "nowrap" => style.flex_wrap = false,
                    "wrap" => style.flex_wrap = true,
                    _ => {}
                }
            }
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
            if let Some(l) = parse_length_or_auto(val, ctx) {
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
                    for tok in split_top_level_ws(&lower) {
                        match tok.parse::<f64>() {
                            Ok(n) if nums.len() < 2 && basis.is_none() => nums.push(n),
                            _ => basis = parse_length_or_auto(tok, ctx),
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
        "order" => {
            if let Ok(n) = val.parse::<i32>() {
                style.order = n;
            }
        }
        _ => return false,
    }
    true
}

/// 溢出、容器类型与变换（CSS Overflow 3、CSS Conditional 5、CSS Transforms 1）。返回 `key` 是否属于本类。
fn apply_overflow_and_transform_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "overflow" | "overflow-x" | "overflow-y" => {
            let lower = val.to_ascii_lowercase();
            if split_top_level_ws(&lower)
                .into_iter()
                .any(|t| matches!(t, "hidden" | "scroll" | "auto" | "clip"))
            {
                style.overflow_scroll_or_clip = true;
            } else if lower == "visible" {
                style.overflow_scroll_or_clip = false;
            }
        }
        "container-type" => {
            let lower = val.to_ascii_lowercase();
            style.container_inline_size = lower.contains("inline-size") || lower == "size";
        }
        "transform" => {
            apply_transform(style, val, ctx);
        }
        "transform-origin" => {
            apply_transform_origin(style, val, ctx);
        }
        _ => return false,
    }
    true
}

fn apply_margin_side(style: &mut ComputedStyle, side: usize, raw: &str, ctx: LengthContext) {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("auto") {
        style.margin[side] = 0.0;
        style.margin_auto[side] = true;
    } else if let Some(px) = eval_length_px(t, ctx) {
        style.margin[side] = px;
        style.margin_auto[side] = false;
    }
}

fn apply_border_shorthand(
    style: &mut ComputedStyle,
    sides: &[usize],
    val: &str,
    ctx: LengthContext,
) {
    let mut visible = false;
    let mut width: f64 = 3.0; // CSS Backgrounds 3 §3.3 初始值 medium
    let mut saw_any = false;
    for tok in split_top_level_ws(val) {
        if let Some(vis) = parse_border_style_visible(tok) {
            visible = vis;
            saw_any = true;
        } else if let Some(w) = parse_border_width_token(tok, ctx) {
            width = w;
            saw_any = true;
        } else if let Some(c) = parse_color(tok) {
            style.border_color = c;
            saw_any = true;
        }
    }
    if saw_any {
        for &s in sides {
            style.border_style_visible[s] = visible;
            style.border_raw_width[s] = width;
        }
    }
}

fn apply_border_width_side(style: &mut ComputedStyle, side: usize, raw: &str, ctx: LengthContext) {
    if let Some(w) = parse_border_width_token(raw.trim(), ctx) {
        style.border_raw_width[side] = w;
    }
}

fn apply_border_style_side(style: &mut ComputedStyle, side: usize, raw: &str) {
    if let Some(vis) = parse_border_style_visible(raw.trim()) {
        style.border_style_visible[side] = vis;
    }
}

fn parse_border_width_token(tok: &str, ctx: LengthContext) -> Option<f64> {
    match tok.to_ascii_lowercase().as_str() {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => eval_length_px(tok, ctx).map(|v| v.max(0.0)),
    }
}

fn parse_border_style_visible(tok: &str) -> Option<bool> {
    match tok.to_ascii_lowercase().as_str() {
        "none" | "hidden" => Some(false),
        "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => {
            Some(true)
        }
        _ => None,
    }
}

fn parse_length_percentage(raw: &str, ctx: LengthContext) -> Option<LengthPercentage> {
    let val = raw.trim();
    if val.is_empty() {
        return None;
    }
    if let Some(pct) = val.strip_suffix('%') {
        let n = pct.trim().parse::<f64>().ok()?;
        if n.is_finite() {
            return Some(LengthPercentage::Percent(n));
        }
        return None;
    }
    if let Some(px) = eval_length_px(val, ctx) {
        return Some(LengthPercentage::Px(px));
    }
    // 含 `%` 的数学表达式（如 `calc(50% - 10px)`）：先校验语法合法性，再延后到布局阶段按参照尺寸求值。
    let probe_ctx = LengthContext {
        percent_base: Some(100.0),
        ..ctx
    };
    eval_length_px(val, probe_ctx)?;
    Some(LengthPercentage::Expr {
        raw: val.to_owned(),
        ctx,
    })
}

fn parse_scale_factor(raw: &str) -> Option<f64> {
    let val = raw.trim();
    if let Some(pct) = val.strip_suffix('%') {
        let n = pct.trim().parse::<f64>().ok()?;
        return n.is_finite().then_some(n / 100.0);
    }
    let n = val.parse::<f64>().ok()?;
    n.is_finite().then_some(n)
}

fn apply_transform(style: &mut ComputedStyle, val: &str, ctx: LengthContext) {
    let trimmed = val.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("initial") {
        style.transforms.clear();
        return;
    }
    let mut ops: Vec<TransformOp> = Vec::new();
    for tok in split_top_level_ws(trimmed) {
        let Some(open) = tok.find('(') else {
            return;
        };
        if !tok.ends_with(')') {
            return;
        }
        let name = tok[..open].trim().to_ascii_lowercase();
        let inner = &tok[open + 1..tok.len() - 1];
        match name.as_str() {
            "translatex" => {
                let Some(x) = parse_length_percentage(inner, ctx) else {
                    return;
                };
                ops.push(TransformOp::Translate(x, LengthPercentage::ZERO));
            }
            "translatey" => {
                let Some(y) = parse_length_percentage(inner, ctx) else {
                    return;
                };
                ops.push(TransformOp::Translate(LengthPercentage::ZERO, y));
            }
            "translate" => {
                let args = split_top_level(inner, b',');
                if args.is_empty() || args.len() > 2 {
                    return;
                }
                let Some(x) = parse_length_percentage(args[0], ctx) else {
                    return;
                };
                let y = match args.get(1) {
                    Some(a) => {
                        let Some(v) = parse_length_percentage(a, ctx) else {
                            return;
                        };
                        v
                    }
                    None => LengthPercentage::ZERO,
                };
                ops.push(TransformOp::Translate(x, y));
            }
            "scale" => {
                let args = split_top_level(inner, b',');
                if args.is_empty() || args.len() > 2 {
                    return;
                }
                let Some(sx) = parse_scale_factor(args[0]) else {
                    return;
                };
                let sy = match args.get(1) {
                    Some(a) => {
                        let Some(v) = parse_scale_factor(a) else {
                            return;
                        };
                        v
                    }
                    None => sx,
                };
                ops.push(TransformOp::Scale(sx, sy));
            }
            "scalex" => {
                let Some(sx) = parse_scale_factor(inner) else {
                    return;
                };
                ops.push(TransformOp::Scale(sx, 1.0));
            }
            "scaley" => {
                let Some(sy) = parse_scale_factor(inner) else {
                    return;
                };
                ops.push(TransformOp::Scale(1.0, sy));
            }
            _ => return,
        }
    }
    if !ops.is_empty() {
        style.transforms = ops;
    }
}

fn apply_transform_origin(style: &mut ComputedStyle, val: &str, ctx: LengthContext) {
    let trimmed = val.trim();
    if trimmed.eq_ignore_ascii_case("initial") {
        style.transform_origin = [
            LengthPercentage::Percent(50.0),
            LengthPercentage::Percent(50.0),
        ];
        return;
    }
    let toks = split_top_level_ws(trimmed);
    if toks.is_empty() || toks.len() > 3 {
        return;
    }
    let parse_horiz = |t: &str| -> Option<LengthPercentage> {
        match t.to_ascii_lowercase().as_str() {
            "left" => Some(LengthPercentage::Percent(0.0)),
            "center" => Some(LengthPercentage::Percent(50.0)),
            "right" => Some(LengthPercentage::Percent(100.0)),
            _ => parse_length_percentage(t, ctx),
        }
    };
    let parse_vert = |t: &str| -> Option<LengthPercentage> {
        match t.to_ascii_lowercase().as_str() {
            "top" => Some(LengthPercentage::Percent(0.0)),
            "center" => Some(LengthPercentage::Percent(50.0)),
            "bottom" => Some(LengthPercentage::Percent(100.0)),
            _ => parse_length_percentage(t, ctx),
        }
    };
    let (ox, oy) = match toks.len() {
        1 => match toks[0].to_ascii_lowercase().as_str() {
            "top" => (
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(0.0),
            ),
            "bottom" => (
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(100.0),
            ),
            _ => {
                let Some(x) = parse_horiz(toks[0]) else {
                    return;
                };
                (x, LengthPercentage::Percent(50.0))
            }
        },
        _ => {
            let t0 = toks[0].to_ascii_lowercase();
            let t1 = toks[1].to_ascii_lowercase();
            let swapped =
                matches!(t0.as_str(), "top" | "bottom") || matches!(t1.as_str(), "left" | "right");
            if swapped {
                let (Some(y), Some(x)) = (parse_vert(toks[0]), parse_horiz(toks[1])) else {
                    return;
                };
                (x, y)
            } else {
                let (Some(x), Some(y)) = (parse_horiz(toks[0]), parse_vert(toks[1])) else {
                    return;
                };
                (x, y)
            }
        }
    };
    style.transform_origin = [ox, oy];
}

fn parse_list_style_type(val: &str) -> Option<ListStyleType> {
    match val.trim().to_ascii_lowercase().as_str() {
        "none" => Some(ListStyleType::None),
        "disc" => Some(ListStyleType::Disc),
        "circle" => Some(ListStyleType::Circle),
        "square" => Some(ListStyleType::Square),
        "decimal" => Some(ListStyleType::Decimal),
        "disclosure-closed" => Some(ListStyleType::DisclosureClosed),
        "disclosure-open" => Some(ListStyleType::DisclosureOpen),
        _ => None,
    }
}

fn parse_list_style_position(val: &str) -> Option<ListStylePosition> {
    match val.trim().to_ascii_lowercase().as_str() {
        "outside" => Some(ListStylePosition::Outside),
        "inside" => Some(ListStylePosition::Inside),
        _ => None,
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

fn parse_line_height(raw: &str, ctx: LengthContext) -> Option<LineHeight> {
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
            return Some(LineHeight::LengthPx(ctx.em * n / 100.0));
        }
    }
    eval_length_px(val, ctx).map(LineHeight::LengthPx)
}

fn parse_font_size(raw: &str, parent_fs: f64, ctx: LengthContext) -> Option<f64> {
    let val = raw.trim();
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Some(parent_fs * n / 100.0);
            }
        }
    }
    eval_length_px(val, ctx).filter(|&px| px >= 0.0)
}

fn parse_length_or_auto(raw: &str, ctx: LengthContext) -> Option<LengthOrAuto> {
    let val = raw.trim();
    if val.eq_ignore_ascii_case("auto") {
        return Some(LengthOrAuto::Auto);
    }
    if let Some(cqw) = parse_cqw(val) {
        return Some(LengthOrAuto::Cqw(cqw));
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() {
                return Some(LengthOrAuto::Percent(n));
            }
        }
    }
    eval_length_px(val, ctx).map(LengthOrAuto::Px)
}

fn parse_min_size(raw: &str, ctx: LengthContext) -> Option<MinSize> {
    let val = raw.trim();
    let lower = val.to_ascii_lowercase();
    match lower.as_str() {
        "auto" => return Some(MinSize::Auto),
        "min-content" => return Some(MinSize::MinContent),
        "max-content" => return Some(MinSize::MaxContent),
        _ => {}
    }
    if let Some(cqw) = parse_cqw(val) {
        return Some(MinSize::Cqw(cqw));
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Some(MinSize::Percent(n));
            }
        }
    }
    eval_length_px(val, ctx).map(|px| MinSize::Px(px.max(0.0)))
}

fn parse_max_size(raw: &str, ctx: LengthContext) -> Option<MaxSize> {
    let val = raw.trim();
    let lower = val.to_ascii_lowercase();
    match lower.as_str() {
        "none" => return Some(MaxSize::None),
        "min-content" => return Some(MaxSize::MinContent),
        "max-content" => return Some(MaxSize::MaxContent),
        _ => {}
    }
    if let Some(cqw) = parse_cqw(val) {
        return Some(MaxSize::Cqw(cqw));
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Some(MaxSize::Percent(n));
            }
        }
    }
    eval_length_px(val, ctx).map(|px| MaxSize::Px(px.max(0.0)))
}

fn parse_box_edges(raw: &str, ctx: LengthContext) -> Option<[f64; 4]> {
    let toks = split_top_level_ws(raw);
    let mut parts: Vec<f64> = Vec::with_capacity(toks.len());
    for t in toks {
        parts.push(eval_length_px(t, ctx)?.max(0.0));
    }
    match parts.as_slice() {
        [a] => Some([*a, *a, *a, *a]),
        [v, h] => Some([*v, *h, *v, *h]),
        [t, h, b] => Some([*t, *h, *b, *h]),
        [t, r, b, l] => Some([*t, *r, *b, *l]),
        _ => None,
    }
}

fn parse_margin_edges(raw: &str, ctx: LengthContext) -> Option<([f64; 4], [bool; 4])> {
    let toks = split_top_level_ws(raw);
    let mut parts: Vec<(f64, bool)> = Vec::with_capacity(toks.len());
    for t in toks {
        if t.eq_ignore_ascii_case("auto") {
            parts.push((0.0, true));
        } else {
            parts.push((eval_length_px(t, ctx)?, false));
        }
    }
    let expanded = match parts.as_slice() {
        [a] => [*a, *a, *a, *a],
        [v, h] => [*v, *h, *v, *h],
        [t, h, b] => [*t, *h, *b, *h],
        [t, r, b, l] => [*t, *r, *b, *l],
        _ => return None,
    };
    Some((
        [expanded[0].0, expanded[1].0, expanded[2].0, expanded[3].0],
        [expanded[0].1, expanded[1].1, expanded[2].1, expanded[3].1],
    ))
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
        if hex.is_ascii() && hex.len() == 3 {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            return Some([r, g, b, 255]);
        }
        if hex.is_ascii() && hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some([r, g, b, 255]);
        }
    }
    if let Some(inner) = val
        .strip_prefix("rgb(")
        .or_else(|| val.strip_prefix("rgba("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let nums: Vec<f64> = inner
            .split([',', ' ', '/'])
            .filter(|t| !t.is_empty())
            .filter_map(|t| t.parse::<f64>().ok())
            .collect();
        if nums.len() >= 3 {
            let r = nums[0].clamp(0.0, 255.0).round() as u8;
            let g = nums[1].clamp(0.0, 255.0).round() as u8;
            let b = nums[2].clamp(0.0, 255.0).round() as u8;
            let a = nums
                .get(3)
                .map_or(255u8, |&v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
            return Some([r, g, b, a]);
        }
    }
    None
}

/// 递归解析本节点声明的自定义属性（支持同节点自定义属性互相引用及带嵌套回退的 `var()`）。
fn resolve_custom_prop(
    name: &str,
    own_raw: &BTreeMap<String, String>,
    inherited: &BTreeMap<String, String>,
    cache: &mut BTreeMap<String, String>,
    visiting: &mut BTreeSet<String>,
) -> Option<String> {
    if let Some(v) = cache.get(name) {
        return Some(v.clone());
    }
    let Some(raw) = own_raw.get(name) else {
        return inherited.get(name).cloned();
    };
    if !visiting.insert(name.to_owned()) {
        return None;
    }
    let mut cur = raw.clone();
    for _depth in 0..16 {
        let Some((start, open, close)) = find_innermost_var(&cur) else {
            break;
        };
        let inside = &cur[open..close];
        let (var_name, fallback) = split_var_args(inside);
        let replacement = resolve_custom_prop(var_name, own_raw, inherited, cache, visiting)
            .or_else(|| fallback.map(str::to_owned))
            .unwrap_or_default();
        cur = format!("{}{replacement}{}", &cur[..start], &cur[close + 1..]);
    }
    visiting.remove(name);
    cache.insert(name.to_owned(), cur.clone());
    Some(cur)
}

/// 括号感知地由内向外展开 `var(--name, fallback)`（支持任意嵌套如 `var(--a, var(--b, 12px))`）。
fn resolve_vars(value: &str, custom_props: &BTreeMap<String, String>) -> String {
    let mut cur = value.to_owned();
    for _depth in 0..16 {
        let Some((start, open, close)) = find_innermost_var(&cur) else {
            break;
        };
        let inside = &cur[open..close];
        let (name, fallback) = split_var_args(inside);
        let replacement = custom_props
            .get(name)
            .map(String::as_str)
            .or(fallback)
            .unwrap_or("");
        cur = format!("{}{replacement}{}", &cur[..start], &cur[close + 1..]);
    }
    cur
}

/// 查找最内层（或从左到右第一个不含嵌套 `var(`）的 `var(...)` 起止字节位置。
fn find_innermost_var(s: &str) -> Option<(usize, usize, usize)> {
    let bytes = s.as_bytes();
    let mut best: Option<(usize, usize, usize)> = None;
    let mut i: usize = 0;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4].eq_ignore_ascii_case(b"var(") {
            let open = i + 4;
            if let Some(rel_close) = find_matching_paren(&s[open..]) {
                let close = open + rel_close;
                best = Some((i, open, close));
                // 继续往里扫，找到嵌套在其中的内层 var(。
                i = open;
                continue;
            }
        }
        i += 1;
    }
    best
}

fn split_var_args(inside: &str) -> (&str, Option<&str>) {
    match find_top_level_byte(inside, b',') {
        Some(pos) => (inside[..pos].trim(), Some(inside[pos + 1..].trim())),
        None => (inside.trim(), None),
    }
}

/// 解析声明块：尊重引号与括号内的分号（例如 `url("data:font/woff;base64,...")`），
/// 同时提取并剥离声明末尾的 `!important`（CSS Cascade 5 §6.1）。
fn parse_declarations(body: &str) -> Vec<Declaration> {
    let mut out: Vec<Declaration> = Vec::new();
    for part in split_top_level(body, b';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(colon) = find_top_level_byte(trimmed, b':') else {
            continue;
        };
        let key = trimmed[..colon].trim();
        let raw_val = trimmed[colon + 1..].trim();
        if key.is_empty() || raw_val.is_empty() {
            continue;
        }
        let (val, important) = strip_important(raw_val);
        if val.is_empty() {
            continue;
        }
        let norm_key = if key.starts_with("--") {
            key.to_owned()
        } else {
            key.to_ascii_lowercase()
        };
        out.push(Declaration {
            key: norm_key,
            value: val.to_owned(),
            important,
        });
    }
    out
}

fn strip_important(raw: &str) -> (&str, bool) {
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

/// 解析复杂选择器（支持 ` `、`>`、`+`、`~` 组合器，不拆开括号 / 方括号 / 引号内部）。
fn parse_selector(raw: &str) -> Selector {
    let mut parts: Vec<(Combinator, SimpleSelector)> = Vec::new();
    let bytes = raw.as_bytes();
    let mut i: usize = 0;
    let mut next_comb = Combinator::None;

    while i < bytes.len() {
        let mut saw_ws = false;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            saw_ws = true;
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'>' => {
                next_comb = Combinator::Child;
                i += 1;
                continue;
            }
            b'+' => {
                next_comb = Combinator::NextSibling;
                i += 1;
                continue;
            }
            b'~' => {
                next_comb = Combinator::SubsequentSibling;
                i += 1;
                continue;
            }
            _ => {}
        }
        if !parts.is_empty() && next_comb == Combinator::None && saw_ws {
            next_comb = Combinator::Descendant;
        }
        let start = i;
        let mut paren_depth: usize = 0;
        let mut bracket_depth: usize = 0;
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
                b'(' => paren_depth += 1,
                b')' => paren_depth = paren_depth.saturating_sub(1),
                b'[' => bracket_depth += 1,
                b']' => bracket_depth = bracket_depth.saturating_sub(1),
                b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'+' | b'~'
                    if paren_depth == 0 && bracket_depth == 0 =>
                {
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        let token = &raw[start..i];
        if !token.is_empty() {
            let simple = parse_simple_selector(token);
            let comb = if parts.is_empty() {
                Combinator::None
            } else if next_comb == Combinator::None {
                Combinator::Descendant
            } else {
                next_comb
            };
            parts.push((comb, simple));
            next_comb = Combinator::None;
        }
    }

    let specificity = compute_selector_specificity(&parts);
    Selector { parts, specificity }
}

fn compute_selector_specificity(parts: &[(Combinator, SimpleSelector)]) -> (u32, u32, u32) {
    let mut id_cnt: u32 = 0;
    let mut cls_cnt: u32 = 0;
    let mut tag_cnt: u32 = 0;
    for (_, s) in parts {
        if s.id.is_some() {
            id_cnt += 1;
        }
        cls_cnt += s.classes.len() as u32 + s.attrs.len() as u32;
        if s.tag.is_some() {
            tag_cnt += 1;
        }
        for p in &s.pseudos {
            match p {
                PseudoClass::Where(_) => {}
                PseudoClass::Is(list) | PseudoClass::Not(list) => {
                    if let Some(max_sp) = list.iter().map(|sel| sel.specificity).max() {
                        id_cnt += max_sp.0;
                        cls_cnt += max_sp.1;
                        tag_cnt += max_sp.2;
                    }
                }
                _ => cls_cnt += 1,
            }
        }
    }
    (id_cnt, cls_cnt, tag_cnt)
}

fn parse_simple_selector(token: &str) -> SimpleSelector {
    let mut s = SimpleSelector::default();
    if token == "*" {
        return s;
    }
    let bytes = token.as_bytes();
    let mut i: usize = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'*' => {
                i += 1;
            }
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
                if let Some(rel_end) = find_top_level_byte(&token[i..], b']') {
                    let inside = token[i..i + rel_end].trim();
                    if let Some(parsed) = parse_attr_selector(inside) {
                        s.attrs.push(parsed);
                    } else {
                        s.unsupported = true;
                    }
                    i += rel_end + 1;
                } else {
                    s.unsupported = true;
                    break;
                }
            }
            b':' => {
                // `::` 伪元素选择器不匹配普通 DOM 元素。
                if bytes.get(i + 1) == Some(&b':') {
                    s.unsupported = true;
                    break;
                }
                i += 1;
                let name_start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':' | b'(') {
                    i += 1;
                }
                let name = token[name_start..i].to_ascii_lowercase();
                if bytes.get(i) == Some(&b'(') {
                    let open = i + 1;
                    let Some(rel_close) = find_matching_paren(&token[open..]) else {
                        s.unsupported = true;
                        break;
                    };
                    let inner = &token[open..open + rel_close];
                    i = open + rel_close + 1;
                    match name.as_str() {
                        "where" => {
                            let alts = parse_selector_list_forgiving(inner);
                            s.pseudos.push(PseudoClass::Where(alts));
                        }
                        "is" => {
                            let alts = parse_selector_list_forgiving(inner);
                            s.pseudos.push(PseudoClass::Is(alts));
                        }
                        "not" => {
                            let mut alts: Vec<Selector> = Vec::new();
                            let mut bad = false;
                            for part in split_top_level(inner, b',') {
                                let t = part.trim();
                                if t.is_empty() {
                                    continue;
                                }
                                let sel = parse_selector(t);
                                if sel.parts.is_empty()
                                    || sel.parts.iter().any(|(_, sp)| sp.unsupported)
                                {
                                    bad = true;
                                    break;
                                }
                                alts.push(sel);
                            }
                            if bad || alts.is_empty() {
                                s.unsupported = true;
                            } else {
                                s.pseudos.push(PseudoClass::Not(alts));
                            }
                        }
                        "lang" => {
                            let tag = unquote(inner).to_ascii_lowercase();
                            if tag.is_empty() {
                                s.unsupported = true;
                            } else {
                                s.pseudos.push(PseudoClass::Lang(tag));
                            }
                        }
                        _ => s.unsupported = true,
                    }
                } else {
                    match name.as_str() {
                        "root" => s.pseudos.push(PseudoClass::Root),
                        "first-child" => s.pseudos.push(PseudoClass::FirstChild),
                        "last-child" => s.pseudos.push(PseudoClass::LastChild),
                        "only-child" => s.pseudos.push(PseudoClass::OnlyChild),
                        "first-of-type" => s.pseudos.push(PseudoClass::FirstOfType),
                        "last-of-type" => s.pseudos.push(PseudoClass::LastOfType),
                        "empty" => s.pseudos.push(PseudoClass::Empty),
                        "disabled" => s.pseudos.push(PseudoClass::Disabled),
                        "enabled" => s.pseudos.push(PseudoClass::Enabled),
                        "hover" | "active" | "focus" | "focus-visible" | "focus-within"
                        | "visited" | "target" => s.pseudos.push(PseudoClass::Never),
                        _ => s.unsupported = true,
                    }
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

/// Selectors 4 §4.1 容错选择器列表（`:is()` / `:where()` 忽略列表中的无效项而非整条失效）。
fn parse_selector_list_forgiving(inner: &str) -> Vec<Selector> {
    let mut out: Vec<Selector> = Vec::new();
    for part in split_top_level(inner, b',') {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        let sel = parse_selector(t);
        if !sel.parts.is_empty() && sel.parts.iter().all(|(_, sp)| !sp.unsupported) {
            out.push(sel);
        }
    }
    out
}

fn parse_attr_selector(inside: &str) -> Option<(String, AttrMatch)> {
    let eq_pos = inside.find('=');
    let Some(eq) = eq_pos else {
        let k = inside.trim().to_ascii_lowercase();
        return if k.is_empty() {
            None
        } else {
            Some((k, AttrMatch::Exists))
        };
    };
    let (key_part, op) = if eq > 0 {
        match inside.as_bytes()[eq - 1] {
            b'~' => (&inside[..eq - 1], '~'),
            b'|' => (&inside[..eq - 1], '|'),
            b'^' => (&inside[..eq - 1], '^'),
            b'$' => (&inside[..eq - 1], '$'),
            b'*' => (&inside[..eq - 1], '*'),
            _ => (&inside[..eq], '='),
        }
    } else {
        return None;
    };
    let key = key_part.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    let val = unquote(&inside[eq + 1..]).to_owned();
    let m = match op {
        '~' => AttrMatch::Includes(val),
        '|' => AttrMatch::DashMatch(val),
        '^' => AttrMatch::Prefix(val),
        '$' => AttrMatch::Suffix(val),
        '*' => AttrMatch::Substring(val),
        _ => AttrMatch::Equals(val),
    };
    Some((key, m))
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
        Combinator::NextSibling => {
            let Some(prev) = prev_element_sibling(dom, cur_id) else {
                return false;
            };
            matches_simple(dom, prev, prev_simple) && matches_chain(dom, prev, parts, idx - 1)
        }
        Combinator::SubsequentSibling => {
            let mut cur = prev_element_sibling(dom, cur_id);
            while let Some(sib) = cur {
                if matches_simple(dom, sib, prev_simple) && matches_chain(dom, sib, parts, idx - 1)
                {
                    return true;
                }
                cur = prev_element_sibling(dom, sib);
            }
            false
        }
        Combinator::None => true,
    }
}

fn prev_element_sibling(dom: &DomTree, id: NodeId) -> Option<NodeId> {
    let parent = dom.node(id).parent?;
    let siblings = &dom.node(parent).children;
    let pos = siblings.iter().position(|&c| c == id)?;
    siblings[..pos]
        .iter()
        .rev()
        .copied()
        .find(|&c| matches!(dom.node(c).kind, NodeKind::Element { .. }))
}

fn next_element_sibling(dom: &DomTree, id: NodeId) -> Option<NodeId> {
    let parent = dom.node(id).parent?;
    let siblings = &dom.node(parent).children;
    let pos = siblings.iter().position(|&c| c == id)?;
    siblings[pos + 1..]
        .iter()
        .copied()
        .find(|&c| matches!(dom.node(c).kind, NodeKind::Element { .. }))
}

fn matches_simple(dom: &DomTree, id: NodeId, s: &SimpleSelector) -> bool {
    if s.unsupported {
        return false;
    }
    let NodeKind::Element { tag, attrs } = &dom.node(id).kind else {
        return false;
    };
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
    for (k, matcher) in &s.attrs {
        let Some(actual) = attrs.get(k) else {
            return false;
        };
        let ok = match matcher {
            AttrMatch::Exists => true,
            AttrMatch::Equals(v) => actual == v,
            AttrMatch::Includes(v) => {
                !v.is_empty() && actual.split_ascii_whitespace().any(|t| t == v)
            }
            AttrMatch::DashMatch(v) => {
                actual == v
                    || (actual.starts_with(v.as_str())
                        && actual.as_bytes().get(v.len()) == Some(&b'-'))
            }
            AttrMatch::Prefix(v) => !v.is_empty() && actual.starts_with(v.as_str()),
            AttrMatch::Suffix(v) => !v.is_empty() && actual.ends_with(v.as_str()),
            AttrMatch::Substring(v) => !v.is_empty() && actual.contains(v.as_str()),
        };
        if !ok {
            return false;
        }
    }
    for pseudo in &s.pseudos {
        let ok = match pseudo {
            PseudoClass::Root => dom.document_element() == Some(id),
            PseudoClass::FirstChild => prev_element_sibling(dom, id).is_none(),
            PseudoClass::LastChild => next_element_sibling(dom, id).is_none(),
            PseudoClass::OnlyChild => {
                prev_element_sibling(dom, id).is_none() && next_element_sibling(dom, id).is_none()
            }
            PseudoClass::FirstOfType => {
                let mut prev = prev_element_sibling(dom, id);
                let mut has_same = false;
                while let Some(sib) = prev {
                    if dom.tag_name(sib) == Some(tag.as_str()) {
                        has_same = true;
                        break;
                    }
                    prev = prev_element_sibling(dom, sib);
                }
                !has_same
            }
            PseudoClass::LastOfType => {
                let mut next = next_element_sibling(dom, id);
                let mut has_same = false;
                while let Some(sib) = next {
                    if dom.tag_name(sib) == Some(tag.as_str()) {
                        has_same = true;
                        break;
                    }
                    next = next_element_sibling(dom, sib);
                }
                !has_same
            }
            PseudoClass::Empty => dom
                .node(id)
                .children
                .iter()
                .all(|&c| match &dom.node(c).kind {
                    NodeKind::Comment => true,
                    NodeKind::Text(t) => t.is_empty(),
                    _ => false,
                }),
            PseudoClass::Disabled => {
                matches!(
                    tag.as_str(),
                    "button" | "input" | "select" | "textarea" | "fieldset" | "optgroup" | "option"
                ) && attrs.contains_key("disabled")
            }
            PseudoClass::Enabled => {
                matches!(
                    tag.as_str(),
                    "button" | "input" | "select" | "textarea" | "fieldset" | "optgroup" | "option"
                ) && !attrs.contains_key("disabled")
            }
            PseudoClass::Lang(want) => dom.effective_lang(id).is_some_and(|actual| {
                actual == *want
                    || (actual.starts_with(want.as_str())
                        && actual.as_bytes().get(want.len()) == Some(&b'-'))
            }),
            PseudoClass::Where(alts) | PseudoClass::Is(alts) => {
                alts.iter().any(|alt| matches_selector(dom, id, alt))
            }
            PseudoClass::Not(alts) => !alts.iter().any(|alt| matches_selector(dom, id, alt)),
            PseudoClass::Never => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// 将相对路径或 `file://` URL 解析为本地文件路径（去除 `?query` / `#fragment` 并解码 `%HH`）。
fn resolve_local_path(base_dir: &Path, href: &str) -> PathBuf {
    let trimmed = href.trim();
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed).trim();
    if let Some(rest) = strip_prefix_ci(without_query, "file:///") {
        let decoded = percent_decode_str(rest);
        // Windows 盘符路径（如 `D:/foo`）保持无前导斜杠；Unix 绝对路径保留前导 `/`。
        let bytes = decoded.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return PathBuf::from(decoded);
        }
        return PathBuf::from(format!("/{decoded}"));
    }
    let decoded = percent_decode_str(without_query);
    base_dir.join(decoded)
}

/// 剥除 CSS `/* ... */` 注释（跳过引号字符串内部，避免误删 `data:` URL 或 `content` 中的内容）。
fn strip_css_comments(css: &str) -> String {
    let bytes = css.as_bytes();
    let mut out = String::with_capacity(css.len());
    let mut i: usize = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                out.push('\\');
                i += 1;
                let ch = css[i..].chars().next().expect("UTF-8 边界");
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            if b == q {
                quote = None;
            }
            let ch = css[i..].chars().next().expect("UTF-8 边界");
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(char::from(b));
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < bytes.len() {
                i += 2;
            } else {
                break;
            }
            continue;
        }
        let ch = css[i..].chars().next().expect("UTF-8 边界");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 在引号、圆括号、方括号外部查找目标 ASCII 字节的首次出现位置。
fn find_top_level_byte(s: &str, target: u8) -> Option<usize> {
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

/// 在引号、圆括号、方括号外部按 `sep` 字节拆分字符串。
fn split_top_level(s: &str, sep: u8) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out: Vec<&str> = Vec::new();
    let mut start: usize = 0;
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
        if paren == 0 && bracket == 0 && b == sep {
            out.push(&s[start..i]);
            start = i + 1;
            i += 1;
            continue;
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
    out.push(&s[start..]);
    out
}

/// 在引号与括号外部按 ASCII 空白拆分（保留 `clamp(1px, 2vw, 3px)` 为单个 token）。
fn split_top_level_ws(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out: Vec<&str> = Vec::new();
    let mut i: usize = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut paren: usize = 0;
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
            if paren == 0 && b.is_ascii_whitespace() {
                break;
            }
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => paren += 1,
                b')' => paren = paren.saturating_sub(1),
                _ => {}
            }
            i += 1;
        }
        out.push(&s[start..i]);
    }
    out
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

fn find_matching_paren(s: &str) -> Option<usize> {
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
            b'(' => depth += 1,
            b')' => {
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

/// 从 `@font-face` 的 `src` 描述符中按顺序提取全部候选 `url(...)`：跳过 `local(...)`，并按
/// CSS Fonts 4 §4.3.1 丢弃 `format()` 提示不受支持的条目（字体数据本身解不开时由调用方回退到下一个条目）。
fn extract_src_urls(v: &str) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for item in split_top_level(v, b',') {
        let trimmed = item.trim();
        if let Some(fmt) = extract_top_level_func_arg(trimmed, b"format(") {
            if !is_supported_font_format(fmt) {
                continue;
            }
        }
        if let Some(raw_u) = extract_top_level_func_arg(trimmed, b"url(") {
            let unq = unquote(raw_u);
            if !unq.is_empty() {
                urls.push(unq.to_owned());
            }
        }
    }
    urls
}

fn is_supported_font_format(fmt: &str) -> bool {
    matches!(
        unquote(fmt).to_ascii_lowercase().as_str(),
        "truetype"
            | "opentype"
            | "woff"
            | "woff2"
            | "collection"
            | "truetype-variations"
            | "opentype-variations"
            | "woff-variations"
            | "woff2-variations"
    )
}

fn extract_top_level_func_arg<'a>(s: &'a str, func_prefix: &[u8]) -> Option<&'a str> {
    let bytes = s.as_bytes();
    let plen = func_prefix.len();
    let mut i: usize = 0;
    let mut quote: Option<u8> = None;
    let mut paren: usize = 0;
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
        if paren == 0
            && i + plen <= bytes.len()
            && bytes[i..i + plen].eq_ignore_ascii_case(func_prefix)
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'-')
        {
            let open = i + plen;
            if let Some(rel_close) = find_matching_paren(&s[open..]) {
                return Some(&s[open..open + rel_close]);
            }
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    None
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn unquote(s: &str) -> &str {
    let t = s.trim();
    t.strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .or_else(|| t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
        .unwrap_or(t)
        .trim()
}
