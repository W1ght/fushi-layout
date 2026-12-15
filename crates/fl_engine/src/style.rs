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

#[path = "table_hints.rs"]
mod table_hints;
#[path = "table_style.rs"]
mod table_style;
pub(crate) use table_style::anonymous_box as anonymous_table_box;
pub use table_style::{BorderKind, CellAlign, Role as TableRole, TableStyle};
#[path = "button.rs"]
mod button;
#[path = "clip_path.rs"]
pub(crate) mod clip_path;
#[path = "columns.rs"]
mod columns;
#[path = "page_style.rs"]
mod page_style;
pub(crate) use columns::{BoxDecorationBreak, BreakBetween, ColumnStride, FragmentationKind};
#[path = "counters.rs"]
mod counters;
#[path = "css_position.rs"]
pub(crate) mod css_position;
#[path = "effects.rs"]
mod effects;
#[path = "flex_style.rs"]
pub(crate) mod flex_style;
#[path = "forms.rs"]
pub(crate) mod forms;
#[path = "fx_style.rs"]
pub(crate) mod fx_style;
#[path = "gradient.rs"]
pub(crate) mod gradient;
pub use flex_style::AlignContent;
#[path = "font_size.rs"]
mod font_size;
#[path = "grid_style.rs"]
pub(crate) mod grid_style;
#[path = "image_style.rs"]
pub(crate) mod image_style;
#[path = "list_ordinal.rs"]
mod list_ordinal;
#[path = "media.rs"]
mod media;
#[path = "nth.rs"]
mod nth;
#[path = "overflow_style.rs"]
pub(crate) mod overflow_style;
#[path = "position_style.rs"]
mod position_style;
#[path = "quirks.rs"]
mod quirks;
#[path = "quirks_sheet.rs"]
mod quirks_sheet;
#[path = "quotes.rs"]
pub(crate) mod quotes;
#[path = "visibility.rs"]
mod visibility;
pub use visibility::Visibility;
#[path = "shadow.rs"]
pub(crate) mod shadow;
#[path = "shape_style.rs"]
pub(crate) mod shape_style;
#[path = "stacking_style.rs"]
pub(crate) mod stacking_style;
#[path = "style_keywords.rs"]
pub(crate) mod style_keywords;
#[path = "svg_color.rs"]
pub(crate) mod svg_color;
#[path = "svg_style.rs"]
pub(crate) mod svg_style;
#[path = "text_shadow.rs"]
pub(crate) mod text_shadow;
#[path = "transform_style.rs"]
pub(crate) mod transform_style;
pub use style_keywords::{BorderLineStyle, FontStyleKeyword};
#[path = "font_shorthand.rs"]
mod font_shorthand;
pub use effects::{inset_radii, Overflow};
pub use position_style::Position;

use crate::css_math::{eval_length_px, parse_cqw, LengthContext};
use crate::data_url::{
    is_data_url, is_remote_or_unsupported_scheme, parse_data_url, percent_decode_str,
};
use crate::dom::{DomTree, NodeId, NodeKind, StyleSource};
use crate::fonts::FontRegistry;
use crate::frame::{BorderEdge, BorderLine};
#[path = "font_units.rs"]
mod font_units;
use font_units::FontUnits;
#[path = "css_colors.rs"]
mod css_colors;
use css_colors::parse_color;
#[path = "animation/mod.rs"]
pub(crate) mod animation;
#[path = "color_parse.rs"]
mod color_parse;
#[path = "color_scheme.rs"]
mod color_scheme;
#[path = "color_space.rs"]
pub(crate) mod color_space;
#[path = "contrast_color.rs"]
mod contrast_color;
#[path = "decoration.rs"]
pub(crate) mod decoration;
#[path = "emphasis_style.rs"]
pub(crate) mod emphasis_style;
#[path = "generated.rs"]
pub(crate) mod generated;
// 复现 Chrome / Skia 运算的 glibc 单精度函数，全仓共用 fl_blur 里的一份。
pub(crate) use fl_blur::glibc_mathf;
#[path = "hyphenate_style.rs"]
pub(crate) mod hyphenate_style;
#[path = "paint_color.rs"]
pub mod paint_color;
#[path = "supports.rs"]
mod supports;
use generated::Pseudo;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListStyleType {
    Disc,
    None,
    DisclosureClosed,
    DisclosureOpen,
    Circle,
    Square,
    /// 文字型计数器标记：预定义或 `@counter-style` 样式名，或 `symbols()` 匿名样式的原文。
    /// 文字在级联结束后由 [`crate::counter_style::CounterStyleMap`] 生成（见 `marker_counter`）。
    Counter(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStylePosition {
    Outside,
    Inside,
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
pub enum RubyAlign {
    Start,
    Center,
    SpaceBetween,
    SpaceAround,
}

/// `ruby-overhang`（CSS Ruby 1）。`none` 是 `spaces` 的旧值别名：Blink
/// `RubyOverhang::ParseSingleValue` 把 `none` 解析为 `spaces`，计算值里没有 `none`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RubyOverhang {
    Auto,
    Spaces,
}

/// `tab-size` 的计算值，对齐 Blink `TabSize`：`spaces` 为真时 `value` 是空格宽度的倍数，
/// 否则是 CSS 像素长度。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabSize {
    pub value: f64,
    pub spaces: bool,
}

impl Default for TabSize {
    fn default() -> Self {
        Self {
            value: 8.0,
            spaces: true,
        }
    }
}

impl TabSize {
    /// Blink `TabSize::GetPixelSize`。
    pub fn pixel_size(&self, space_width: f64, letter_spacing: f64, word_spacing: f64) -> f64 {
        if self.spaces {
            self.value * (space_width + letter_spacing + word_spacing)
        } else {
            self.value
        }
    }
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
/// `nowrap` / `pre` 是否允许软换行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Nowrap,
    Pre,
    PreWrap,
    PreLine,
    BreakSpaces,
}

/// CSS Text 4 `text-wrap-style`（继承属性）。`stable` 与 `auto` 一样按贪心断行
/// （Blink `ShouldWrapLineGreedy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextWrapStyle {
    Auto,
    Balance,
    Pretty,
    Stable,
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

/// CSS Flexbox `justify-content`。`normal` / `stretch` 解析为 `FlexStart`；
/// `Start / End / Left / Right` 按容器书写方向解析，不随 `*-reverse` 翻转。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifyContent {
    FlexStart,
    FlexEnd,
    Start,
    End,
    Left,
    Right,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// 项目自身对齐 `align-items / align-self / justify-items / justify-self` 的计算值
/// （CSS Box Alignment 3 §6），弹性与网格共用同一个枚举与同一份解析（`flex_style::parse_self_alignment`）。
///
/// - `Auto` 只用于 `*-self`，取容器的 `*-items`；
/// - `Normal`：弹性布局按 `stretch`（Blink `FlexLayoutAlgorithm::ResolvedAlignSelf`）；网格按各轴的自动
///   尺寸行为，非替换元素隐式拉伸、替换元素按 start（Blink `AxisEdgeFromItemPosition`，见
///   `aspect_ratio::AutoSize`）；
/// - `FlexStart / FlexEnd` 在弹性布局随 `wrap-reverse` 互换，在网格等同 `Start / End`；
/// - `Left / Right` 只出现在 `justify-*`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignItems {
    Auto,
    Normal,
    Baseline,
    LastBaseline,
    Start,
    End,
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    Left,
    Right,
}

impl AlignItems {
    /// `*-self: auto` 取容器的 `*-items`。
    pub(crate) fn or_items(self, items: AlignItems) -> AlignItems {
        if self == AlignItems::Auto {
            items
        } else {
            self
        }
    }

    /// 弹性项目在交叉轴上是否按 stretch 对齐（`normal` 在弹性布局里就是 stretch）。
    pub(crate) fn flex_stretches(self) -> bool {
        matches!(
            self,
            AlignItems::Stretch | AlignItems::Normal | AlignItems::Auto
        )
    }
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
            Self::Layer => Some(crate::pipeline::Axes::default().css(font_size_px, line_height)),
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
    /// CSS Sizing 3 §3.2 `fit-content`：`min(max-content, max(min-content, 可用空间))`。
    FitContent,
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
    /// Blink `kSpaceFirst`：段首不挤压，折行后的行首挤压开标点。
    SpaceFirst,
    TrimStart,
}

/// CSS Text 4 `text-autospace`。Blink（CfT 158）只接受 `no-autospace`（初始值）与 `normal`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAutospace {
    NoAutospace,
    Normal,
}

/// CSS Text 4 `text-justify`（Blink `TextJustify`）；`distribute` 在解析时映射为 `inter-character`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextJustify {
    Auto,
    None,
    InterWord,
    InterCharacter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FloatSide {
    None,
    Left,
    Right,
    Both,
}

/// 单个元素的计算样式（ComputedStyle）。
#[derive(Debug, Clone)]
pub struct ComputedStyle {
    pub display: Display,
    /// Blink `ComputedStyle::IsOriginalDisplayInlineType`：块化（绝对 / 固定定位）之前的
    /// 外部显示类型为行内级。脱流盒的静态位置据此取行内位置还是下一行起点。
    pub(crate) original_display_inline: bool,
    pub(crate) float: FloatSide,
    pub(crate) clear: FloatSide,
    pub(crate) flow_root: bool,
    pub position: Position,
    pub(crate) z_index: Option<i32>,
    /// 物理上、右、下、左，None 表示 auto。
    pub inset: [Option<LengthPercentage>; 4],
    pub table: TableStyle,
    /// `visibility`（继承），见 visibility.rs。
    pub visibility: Visibility,
    pub box_sizing: BoxSizing,
    pub list_style_type: ListStyleType,
    pub list_style_position: ListStylePosition,
    pub(crate) marker_string: Option<String>,
    pub(crate) marker_ordinal: i32,
    marker_override: bool,
    /// `list-style-image` 的图片地址（继承属性）。
    pub(crate) list_style_image: Option<std::sync::Arc<str>>,
    /// 计数器标记文字 (prefix + 表示, suffix)，级联后按列表项序号生成；不继承。
    pub(crate) marker_counter: Option<(String, String)>,
    /// `quotes`（继承属性）。
    pub(crate) quotes: quotes::Quotes,
    pub white_space: WhiteSpace,
    pub text_wrap_style: TextWrapStyle,
    pub(crate) baseline_shift: f64,
    pub(crate) align_middle: bool,
    pub(crate) align_top: bool,
    pub(crate) align_bottom: bool,
    pub(crate) align_text_bottom: bool,
    /// `vertical-align: text-top`：盒顶对齐父元素主字体的上缘（Blink `kTextTop`）。
    pub(crate) align_text_top: bool,
    pub(crate) vertical_padding: [Option<LengthPercentage>; 2],
    generated: Vec<(Pseudo, generated::Text, ComputedStyle)>,
    counters: counters::Counters,
    counter_content: Option<String>,
    pub direction: Direction,
    pub writing_mode: WritingMode,
    /// `writing-mode: sideways-rl / sideways-lr`：块流方向记在 `writing_mode`，此标志表示横排排版模式
    /// （字形全部侧转、alphabetic 基线；`sideways-lr` 的行内方向自下而上）。
    pub sideways: bool,
    /// CSS Writing Modes 4 `text-orientation`（继承）。
    pub text_orientation: crate::writing_modes::TextOrientation,
    /// CSS Writing Modes 4 `unicode-bidi`（不继承）。
    pub unicode_bidi: crate::writing_modes::UnicodeBidi,
    pub font_family: Vec<String>,
    /// `font-family` 恰为单个 `monospace` 通用族（决定关键字字号的中号，见 [`font_size`]）。
    pub(crate) font_monospace: bool,
    pub font_size: f64,
    /// 计算字号的来历：是否来自绝对尺寸关键字、是否与祖先字号无关。
    pub(crate) font_size_origin: font_size::SizeOrigin,
    pub font_weight: u16,
    /// 合成斜体在字形局部坐标系中的切变系数。单独继承，避免把合成开关当作样式。
    pub(crate) font_skew: f64,
    pub(crate) synthesize_style: bool,
    /// OpenType 特性相关的继承属性（font-variant-*、font-feature-settings 等）。
    pub(crate) font_variant: crate::font_features::FontVariantStyle,
    /// 字体匹配的请求与合成开关（CSS Fonts 4 §5.2），见 [`crate::fonts::font_match`]。
    pub(crate) font_match: crate::fonts::font_match::FontMatchStyle,
    // 保留独立的计算值，子元素继承后再算出实际用于整形的字号、字重和断行策略。
    font_size_adjust: Option<f64>,
    weight_axis: Option<u16>,
    pub(crate) legacy_break_word: bool,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub text_align_last: Option<TextAlign>,
    pub text_transform: TextTransform,
    pub word_break: WordBreak,
    pub overflow_wrap: OverflowWrap,
    pub line_break: LineBreak,
    pub ruby_position: RubyPosition,
    pub ruby_align: RubyAlign,
    pub ruby_overhang: RubyOverhang,
    pub text_combine_upright: TextCombineUpright,
    pub text_spacing_trim: TextSpacingTrim,
    pub text_autospace: TextAutospace,
    pub text_justify: TextJustify,
    pub(crate) text_emphasis: Option<emphasis_style::EmphasisMark>,
    pub(crate) emphasis_color: Option<[u8; 4]>,
    pub(crate) emphasis_under: bool,
    pub(crate) emphasis_left: bool,
    pub(crate) text_indent: LengthPercentage,
    pub letter_spacing: f64,
    pub word_spacing: f64,
    /// `tab-size`（CSS Text 3 §4.2，继承）。
    pub tab_size: TabSize,
    pub color: [u8; 4],
    dark_scheme: bool,
    pub(crate) button: Option<button::Button>,
    /// 表单控件的种类与状态（`forms.rs`）。
    pub(crate) control: Option<forms::Control>,
    pub background_color: [u8; 4],
    /// 多层背景（渐变层与 url 图片层，及各背景属性的列表值，见 background_layers.rs）；全为初始值时为 None。
    pub(crate) backgrounds: Option<Box<gradient::Backgrounds>>,
    /// object-fit / object-position / image-rendering / aspect-ratio 与 border-image。
    pub(crate) image: image_style::ImageStyle,
    pub(crate) decoration: decoration::Decoration,
    pub text_underline: bool,
    pub text_overline: bool,
    pub text_line_through: bool,
    pub width: LengthOrAuto,
    pub(crate) width_max_content: bool,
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
    /// 各边 `border-style` 是否为 `hidden`（宽度同 `none` 归零，但 Blink `BorderEdge` 不把它算作
    /// 遮住背景边缘，渗色规避要区分）。
    border_hidden: [bool; 4],
    /// 各边 inset / outset 的明暗方向，绘制时由 border_colors() 改色。
    border_bevel: [Bevel; 4],
    /// 各边的线型（含 groove / ridge / inset / outset），由帧按 Blink BoxBorderPainter 展开。
    border_line: [BorderLine; 4],
    /// 兼容旧调用方，取首条可见边的颜色。绘制多色边框请用 border_colors()。
    pub border_color: [u8; 4],
    border_paint: [CascadedColor; 4],
    background_paint: CascadedColor,
    text_fill: CascadedColor,
    /// `color` 的全精度计算值，连同它量化出的 8 位值。Blink 的 `ComputedStyle::Color()` 保存
    /// `blink::Color`（单精度分量与颜色空间），`currentColor` 参与 `color-mix()` / 相对颜色 /
    /// `contrast-color()` 时用的是它，而不是 8 位值。只有 `color` 声明写入；其它地方直接改
    /// 8 位 `color`（呈现提示、UA 链接色等，本来就是 8 位精确值）时标签不再相符，
    /// [`ComputedStyle::current_color`] 退回 8 位值。
    color_exact: Option<(color_space::Color, [u8; 4])>,
    /// `accent-color`（CSS UI 4，继承）：`None` 为 `auto`。
    accent_color: Option<CascadedColor>,
    pub gap: f64,
    pub row_gap: f64,
    pub(crate) grid: grid_style::Grid,
    pub(crate) columns: columns::Columns,
    /// CSS Shapes 1：浮动的 `shape-outside` / `shape-margin` / `shape-image-threshold`（不继承）。
    pub(crate) shape: shape_style::ShapeStyle,
    pub(crate) orphans: u32,
    pub(crate) widows: u32,
    pub hyphens: Hyphens,
    /// `hyphenate-character` 与 `hyphenate-limit-chars`（继承）。
    pub(crate) hyphenate: hyphenate_style::Hyphenate,
    pub flex_direction: FlexDirection,
    pub flex_wrap: bool,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub align_self: AlignItems,
    pub flex_grow: f64,
    pub flex_shrink: f64,
    pub flex_basis: LengthOrAuto,
    pub order: i32,
    /// 弹性布局扩展计算值（wrap-reverse、align-content、last baseline、flex-basis: content 等）。
    pub(crate) flex_ext: flex_style::FlexExt,
    pub opacity: f64,
    pub(crate) shadows: Vec<shadow::Shadow>,
    /// 继承属性 `text-shadow` 的计算值。
    pub(crate) text_shadows: Vec<text_shadow::TextShadow>,
    /// 非继承属性 `clip-path`；`None` 即 none。
    pub(crate) clip_path: Option<clip_path::ClipPath>,
    pub(crate) color_filters: Vec<svg_color::Matrix>,
    /// 非继承属性 `filter` / `backdrop-filter` / `mix-blend-mode` / `isolation`。
    pub(crate) fx: fx_style::Effects,
    /// SVG 绘制属性（fill / stroke / marker 等）的计算值，见 svg_style.rs。
    pub(crate) svg: svg_style::SvgStyle,
    pub border_radius: [[LengthPercentage; 2]; 4],
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    /// 用于 flex 自动最小尺寸。绘制裁剪请分别查询 overflow_x 和 overflow_y。
    pub overflow_scroll_or_clip: bool,
    pub container_inline_size: bool,
    pub transform_origin: [LengthPercentage; 2],
    pub transforms: Vec<TransformOp>,
    pub(crate) rotated_surface: Option<Box<crate::rotated_surface::Sequence>>,
    /// CSS Transforms 1/2 的完整计算值（一般矩阵、独立属性与 3D 属性）。全部不继承。
    pub(crate) transform3d: Option<Box<transform_style::Transform3d>>,
    /// 其余会建立层叠上下文的属性（非继承）。
    pub(crate) stacking: stacking_style::Triggers,
    /// 溢出、包含与旧式弹性盒等不继承的计算值（见 `overflow_style`）。
    pub(crate) overflow_ext: overflow_style::Extras,
    pub custom_props: BTreeMap<String, String>,
}

impl ComputedStyle {
    fn root_default(base_font_size: f64, base_line_height: LineHeight) -> Self {
        Self {
            display: Display::Block,
            original_display_inline: false,
            float: FloatSide::None,
            clear: FloatSide::None,
            flow_root: false,
            position: Position::Static,
            z_index: None,
            inset: [const { None }; 4],
            table: TableStyle::default(),
            visibility: Visibility::Visible,
            box_sizing: BoxSizing::ContentBox,
            list_style_type: ListStyleType::Disc,
            list_style_position: ListStylePosition::Outside,
            marker_string: None,
            marker_ordinal: 1,
            marker_override: false,
            list_style_image: None,
            marker_counter: None,
            quotes: quotes::Quotes::Auto,
            white_space: WhiteSpace::Normal,
            text_wrap_style: TextWrapStyle::Auto,
            baseline_shift: 0.,
            align_middle: false,
            align_top: false,
            align_bottom: false,
            align_text_bottom: false,
            align_text_top: false,
            vertical_padding: [None, None],
            generated: Vec::new(),
            counters: Default::default(),
            counter_content: None,
            direction: Direction::Ltr,
            writing_mode: WritingMode::HorizontalTb,
            sideways: false,
            text_orientation: crate::writing_modes::TextOrientation::Mixed,
            unicode_bidi: crate::writing_modes::UnicodeBidi::Normal,
            font_family: Vec::new(),
            font_size: base_font_size,
            font_weight: 400,
            font_skew: 0.,
            synthesize_style: true,
            font_variant: crate::font_features::FontVariantStyle::NORMAL,
            font_match: Default::default(),
            font_size_adjust: None,
            font_monospace: false,
            font_size_origin: font_size::SizeOrigin::INITIAL,
            weight_axis: None,
            legacy_break_word: false,
            line_height: base_line_height,
            text_align: TextAlign::Start,
            text_align_last: None,
            text_transform: TextTransform::None,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            line_break: LineBreak::Auto,
            ruby_position: RubyPosition::Over,
            ruby_align: RubyAlign::SpaceAround,
            ruby_overhang: RubyOverhang::Auto,
            text_combine_upright: TextCombineUpright::None,
            text_spacing_trim: TextSpacingTrim::Normal,
            text_autospace: TextAutospace::NoAutospace,
            text_justify: TextJustify::Auto,
            text_emphasis: None,
            emphasis_color: None,
            emphasis_under: false,
            emphasis_left: false,
            text_indent: LengthPercentage::ZERO,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            tab_size: TabSize::default(),
            color: [0, 0, 0, 255],
            dark_scheme: false,
            button: None,
            control: None,
            background_color: [0, 0, 0, 0],
            backgrounds: None,
            image: image_style::ImageStyle::default(),
            background_paint: CascadedColor::Absolute([0; 4]),
            text_fill: CascadedColor::Current,
            color_exact: None,
            accent_color: None,
            border_paint: [CascadedColor::Current; 4],
            decoration: decoration::Decoration::default(),
            text_underline: false,
            text_overline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            width_max_content: false,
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
            border_hidden: [false; 4],
            border_bevel: [Bevel::Flat; 4],
            border_line: [BorderLine::Solid; 4],
            border_color: [0, 0, 0, 255],
            gap: 0.0,
            row_gap: 0.0,
            grid: grid_style::Grid::default(),
            columns: columns::Columns::default(),
            shape: shape_style::ShapeStyle::default(),
            orphans: 2,
            widows: 2,
            hyphens: Hyphens::Manual,
            hyphenate: hyphenate_style::Hyphenate::default(),
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Normal,
            align_self: AlignItems::Auto,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: LengthOrAuto::Auto,
            order: 0,
            flex_ext: flex_style::FlexExt::default(),
            opacity: 1.0,
            shadows: Vec::new(),
            text_shadows: Vec::new(),
            clip_path: None,
            color_filters: Vec::new(),
            fx: fx_style::Effects::default(),
            svg: svg_style::SvgStyle::default(),
            border_radius: effects::SQUARE,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            overflow_scroll_or_clip: false,
            container_inline_size: false,
            transform_origin: [
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(50.0),
            ],
            transforms: Vec::new(),
            rotated_surface: None,
            transform3d: None,
            stacking: stacking_style::Triggers::default(),
            overflow_ext: Default::default(),
            custom_props: BTreeMap::new(),
        }
    }

    /// 伪元素（::before / ::after / ::marker 等）各自的计算样式，供字体匹配逐个改写族栈。
    pub(crate) fn pseudo_styles_mut(&mut self) -> impl Iterator<Item = &mut ComputedStyle> {
        self.generated.iter_mut().map(|(_, _, style)| style)
    }

    fn inherit_from(parent: &ComputedStyle) -> Self {
        Self {
            display: Display::Inline,
            original_display_inline: true,
            float: FloatSide::None,
            clear: FloatSide::None,
            flow_root: false,
            position: Position::Static,
            z_index: None,
            inset: [const { None }; 4],
            table: parent.table.inherited(),
            visibility: parent.visibility,
            box_sizing: BoxSizing::ContentBox,
            list_style_type: parent.list_style_type.clone(),
            list_style_position: parent.list_style_position,
            marker_string: parent.marker_string.clone(),
            marker_ordinal: 1,
            marker_override: false,
            list_style_image: parent.list_style_image.clone(),
            marker_counter: None,
            quotes: parent.quotes.clone(),
            white_space: parent.white_space,
            text_wrap_style: parent.text_wrap_style,
            baseline_shift: 0.,
            align_middle: false,
            align_top: false,
            align_bottom: false,
            align_text_bottom: false,
            align_text_top: false,
            vertical_padding: [None, None],
            generated: Vec::new(),
            counters: Default::default(),
            counter_content: None,
            direction: parent.direction,
            writing_mode: parent.writing_mode,
            sideways: parent.sideways,
            text_orientation: parent.text_orientation,
            unicode_bidi: crate::writing_modes::UnicodeBidi::Normal,
            font_family: parent.font_family.clone(),
            font_monospace: parent.font_monospace,
            font_size: parent.font_size,
            font_size_origin: parent.font_size_origin,
            font_weight: parent.font_weight,
            font_skew: parent.font_skew,
            synthesize_style: parent.synthesize_style,
            font_variant: parent.font_variant.clone(),
            font_match: parent.font_match.clone(),
            font_size_adjust: parent.font_size_adjust,
            weight_axis: parent.weight_axis,
            legacy_break_word: parent.legacy_break_word,
            line_height: parent.line_height,
            text_align: parent.text_align,
            text_align_last: parent.text_align_last,
            text_transform: parent.text_transform,
            word_break: parent.word_break,
            overflow_wrap: parent.overflow_wrap,
            line_break: parent.line_break,
            ruby_position: parent.ruby_position,
            ruby_align: parent.ruby_align,
            ruby_overhang: parent.ruby_overhang,
            text_combine_upright: parent.text_combine_upright,
            text_spacing_trim: parent.text_spacing_trim,
            text_autospace: parent.text_autospace,
            text_justify: parent.text_justify,
            text_emphasis: parent.text_emphasis.clone(),
            emphasis_color: parent.emphasis_color,
            emphasis_under: parent.emphasis_under,
            emphasis_left: parent.emphasis_left,
            text_indent: parent.text_indent.clone(),
            letter_spacing: parent.letter_spacing,
            word_spacing: parent.word_spacing,
            tab_size: parent.tab_size,
            color: parent.color,
            dark_scheme: parent.dark_scheme,
            button: None,
            control: None,
            background_color: [0, 0, 0, 0],
            backgrounds: None,
            image: image_style::ImageStyle::inherit(&parent.image),
            background_paint: CascadedColor::Absolute([0; 4]),
            text_fill: parent.text_fill,
            color_exact: parent.color_exact,
            accent_color: parent.accent_color,
            border_paint: [CascadedColor::Current; 4],
            decoration: parent.decoration.inherited(),
            text_underline: false,
            text_overline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            width_max_content: false,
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
            border_hidden: [false; 4],
            border_bevel: [Bevel::Flat; 4],
            border_line: [BorderLine::Solid; 4],
            border_color: parent.color,
            gap: 0.0,
            row_gap: 0.0,
            grid: grid_style::Grid::default(),
            columns: columns::Columns::default(),
            shape: shape_style::ShapeStyle::default(),
            orphans: parent.orphans,
            widows: parent.widows,
            hyphens: parent.hyphens,
            hyphenate: parent.hyphenate.clone(),
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Normal,
            align_self: AlignItems::Auto,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: LengthOrAuto::Auto,
            order: 0,
            flex_ext: flex_style::FlexExt::default(),
            opacity: 1.0,
            shadows: Vec::new(),
            text_shadows: parent.text_shadows.clone(),
            clip_path: None,
            color_filters: Vec::new(),
            fx: fx_style::Effects::default(),
            svg: svg_style::SvgStyle::inherit_from(&parent.svg),
            border_radius: effects::SQUARE,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            overflow_scroll_or_clip: false,
            container_inline_size: false,
            transform_origin: [
                LengthPercentage::Percent(50.0),
                LengthPercentage::Percent(50.0),
            ],
            transforms: Vec::new(),
            rotated_surface: None,
            transform3d: None,
            stacking: stacking_style::Triggers::default(),
            overflow_ext: Default::default(),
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

// 级联来源段（CSS Cascade 5 §6.1「Cascade Sorting Order」的来源与重要性，升序即优先级升序）。
// 声明排序键 `(段, 层序, 特异性, 出现顺序, 声明序号)` 的第一位，只用这些常量，不写字面量。

/// UA 普通声明（html.css / quirks.css 与按元素状态注入的 UA 规则）。
const BAND_UA: u8 = 0;
/// 作者普通声明（样式表与呈现提示）。
const BAND_AUTHOR: u8 = 1;
/// 行内 `style` 普通声明：作者来源里高于样式表（CSS Style Attributes §3）。
const BAND_INLINE: u8 = 2;
/// 动画来源：作者普通声明之上、`!important` 之下（CSS Cascade 5 §6.1 的 Animation declarations）。
const BAND_ANIMATION: u8 = 3;
/// 作者 `!important`。
const BAND_AUTHOR_IMPORTANT: u8 = 4;
/// 行内 `style` 的 `!important`。
const BAND_INLINE_IMPORTANT: u8 = 5;
/// UA `!important`：高于所有作者声明。
const BAND_UA_IMPORTANT: u8 = 6;
/// 过渡来源：高于所有来源（CSS Cascade 5 §6.1 的 Transition declarations）。
const BAND_TRANSITION: u8 = 7;

/// 级联声明的排序键：`(来源段, 层序, 特异性, 出现顺序, 声明序号)`，升序即优先级升序。
type DeclKey = (u8, u32, (u32, u32, u32), usize, usize);

/// 呈现提示（SVG 呈现属性、HTML 表格与 `<img align>` 属性）的层序：作者来源里最低的层，
/// 与特异性 0、出现顺序 0 一起排在所有作者规则之前（CSS Cascade 5 §6.4.1「presentational hints」）。
const PRESENTATIONAL_HINT_LAYER: u32 = 0;

/// 作者明确写出的声明所在的段：作者 / 行内的普通与 `!important`。动画与过渡是独立来源
/// （CSS Cascade 5 §6.1），不算作者样式；控件据此判断原生外观是否让位（Blink 只看匹配结果里的
/// 作者声明，动画插值另行分析）。
fn is_author_band(band: u8) -> bool {
    matches!(
        band,
        BAND_AUTHOR | BAND_INLINE | BAND_AUTHOR_IMPORTANT | BAND_INLINE_IMPORTANT
    )
}

/// 样式表规则里一条声明的 `(段, 层序)`。普通声明里后声明的层优先、未分层最高；`!important`
/// 反过来，先声明的层优先、未分层最低（CSS Cascade 5 §6.4），所以层序取反。
fn rule_band(origin: Origin, important: bool, layer: u32) -> (u8, u32) {
    match (origin, important) {
        (Origin::Ua, false) => (BAND_UA, layer),
        (Origin::Author, false) => (BAND_AUTHOR, layer),
        (Origin::Author, true) => (BAND_AUTHOR_IMPORTANT, u32::MAX - layer),
        (Origin::Ua, true) => (BAND_UA_IMPORTANT, u32::MAX - layer),
    }
}

/// 单条 CSS 声明（含是否携带 `!important`）。
#[derive(Debug, Clone)]
struct Declaration {
    key: String,
    value: String,
    important: bool,
}

/// 一条 `@page` 规则（css-page-3 §2）：页面选择器列表、顶层声明与嵌套的页边距规则。
#[derive(Debug, Clone)]
struct PageRule {
    media: Vec<String>,
    selectors: Vec<page_style::PageSelector>,
    origin: Origin,
    layer: u32,
    order: usize,
    decls: Vec<Declaration>,
    margins: Vec<(crate::page_margins::MarginSlot, Vec<Declaration>)>,
}

#[derive(Debug, Clone)]
struct StyleRule {
    media: Vec<String>,
    pseudo: Option<Pseudo>,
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
    Link,
    Nth(nth::Nth),
    Focus,
    Root,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    Empty,
    Disabled,
    Enabled,
    /// `:checked`：勾选的复选框 / 单选框与被选中的 option。
    Checked,
    Lang(String),
    Where(Vec<Selector>),
    Is(Vec<Selector>),
    Not(Vec<Selector>),
    Has(Vec<Selector>),
    /// 静态无交互渲染下恒为假的交互状态伪类（`:hover` / `:active` / `:focus-within` 等）。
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
    /// 页面配色（`<meta name="color-scheme">`），`color-scheme: normal` 取它。
    page_scheme: color_scheme::Flags,
    /// 脚本快照带来的动画状态与元素序号。
    anim: &'a animation::TreeState,
}

/// 已解析的样式表集合（含收集到的 `@font-face` 与规则列表）。
pub struct StyleEngine {
    pub(crate) quirks: bool,
    /// 文档是否启用脚本：启用时 `<noscript>` 不生成盒（Blink `HTMLNoScriptElement::LayoutObjectIsNeeded`，
    /// html.css 里没有 noscript 规则、由元素自己处理），禁用时与普通元素一样按层叠结果生成盒。
    pub(crate) scripting: bool,
    rules: Vec<StyleRule>,
    /// `@page` 规则（css-page-3）。只在原生分页时用来求页盒尺寸与页边距。
    page_rules: Vec<PageRule>,
    /// `@keyframes` 规则（文档顺序；同名取最后一条媒体条件成立的）。
    keyframes: Vec<animation::keyframes::KeyframesRule>,
    fonts: FontRegistry,
    next_order: usize,
    layer_names: Vec<String>,
    /// `@counter-style` 规则：(媒体条件, 层, 规则)，按出现顺序。
    counter_styles: Vec<(Vec<String>, u32, crate::counter_style::CounterStyleRule)>,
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
        quirks: false,
        scripting: true,
        rules: Vec::new(),
        page_rules: Vec::new(),
        keyframes: Vec::new(),
        fonts: FontRegistry::new(),
        next_order: 0,
        layer_names: Vec::new(),
        counter_styles: Vec::new(),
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

    // 字体数据由 Arc 共享。保留同一组面以求值 ex/ch 和 font-size-adjust。
    engine.fonts = fonts.clone();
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
            if let Some(name) = strip_prefix_ci(header, "@counter-style") {
                // CSS Counter Styles 3 §3：名字非法或符号不满足 system 要求时整条规则无效。
                if origin == Origin::Author && name.starts_with(char::is_whitespace) {
                    let descriptors: Vec<(String, String)> = parse_declarations(body)
                        .into_iter()
                        .map(|d| (d.key, d.value))
                        .collect();
                    if let Some(rule) =
                        crate::counter_style::CounterStyleRule::parse(name, &descriptors)
                    {
                        self.counter_styles.push((Vec::new(), layer, rule));
                    }
                }
                continue;
            }
            if let Some(families) = strip_prefix_ci(header, "@font-feature-values") {
                fonts.add_feature_values(families, body);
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
            if let Some(condition) = strip_prefix_ci(header, "@media") {
                // 视口在 compute_tree_with_viewport 时才确定；保留规则原始顺序与层。
                let start = self.rules.len();
                let counter_start = self.counter_styles.len();
                let page_start = self.page_rules.len();
                let keyframes_start = self.keyframes.len();
                self.parse_stylesheet(body, origin, layer, css_dir, fonts);
                for rule in &mut self.rules[start..] {
                    rule.media.push(condition.to_ascii_lowercase());
                }
                for (media, _, _) in &mut self.counter_styles[counter_start..] {
                    media.push(condition.to_ascii_lowercase());
                }
                for rule in &mut self.page_rules[page_start..] {
                    rule.media.push(condition.to_ascii_lowercase());
                }
                for rule in &mut self.keyframes[keyframes_start..] {
                    rule.media.push(condition.to_ascii_lowercase());
                }
                continue;
            }
            if let Some(prelude) = strip_prefix_ci(header, "@page") {
                // css-page-3 §2：选择器非法时整条规则无效；页边距盒是嵌套的 at 规则。
                if let Some(selectors) = page_style::parse_page_selectors(prelude) {
                    let (top, nested) = page_style::split_page_body(body);
                    let order = self.next_order;
                    self.next_order += 1;
                    self.page_rules.push(PageRule {
                        media: Vec::new(),
                        selectors,
                        origin,
                        layer,
                        order,
                        decls: parse_declarations(&top),
                        margins: page_style::margin_rules(nested),
                    });
                }
                continue;
            }
            if let Some(condition) = strip_prefix_ci(header, "@supports") {
                if supports::enabled(condition) {
                    self.parse_stylesheet(body, origin, layer, css_dir, fonts);
                }
                continue;
            }
            // CSS Animations 1 §4：`@keyframes`（含 `-webkit-` 别名）。名字非法的整条忽略。
            if let Some(name) = strip_prefix_ci(header, "@keyframes")
                .or_else(|| strip_prefix_ci(header, "@-webkit-keyframes"))
                .filter(|rest| rest.starts_with(|c: char| c.is_ascii_whitespace()))
                .and_then(animation::keyframes::parse_name)
            {
                self.keyframes
                    .push(animation::keyframes::parse_body(name, Vec::new(), body));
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
                let (base, pseudo) = Pseudo::split(trimmed);
                let selector =
                    if pseudo.is_some() && base.ends_with([' ', '\t', '\n', '>', '+', '~']) {
                        format!("{base}*")
                    } else {
                        base.to_string()
                    };
                let mut sel = parse_selector(&selector);
                if pseudo.is_some() {
                    sel.specificity.2 += 1;
                }
                if sel.parts.is_empty() || sel.parts.iter().any(|(_, s)| s.unsupported) {
                    continue;
                }
                let order = self.next_order;
                self.next_order += 1;
                self.rules.push(StyleRule {
                    media: Vec::new(),
                    pseudo,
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
            let mut root_style =
                ComputedStyle::root_default(INITIAL_FONT_SIZE_PX, LineHeight::Normal);
            // 初始样式的使用配色取页面配色（Blink `InitialStyleBuilderForElement`），
            // 根元素未写 color-scheme 时由此继承。
            let page_scheme = color_scheme::page_flags(dom);
            root_style.dark_scheme = page_scheme.used_dark();
            let anim = animation::TreeState::from_dom(dom);
            let tree = CascadeTree {
                dom,
                viewport_w,
                viewport_h,
                page_scheme,
                anim: &anim,
            };
            self.compute_node(
                &tree,
                root,
                &root_style,
                INITIAL_FONT_SIZE_PX,
                &mut styles,
                None,
            );
            if self.scripting {
                // 启用脚本的文档里 noscript 不生成盒（内容是原始文本），等同于计算值 display: none。
                for node in &dom.nodes {
                    if dom.tag_name(node.id) == Some("noscript") {
                        if let Some(style) = styles.get_mut(&node.id) {
                            style.display = Display::None;
                        }
                    }
                }
            }
            list_ordinal::number_items(dom, &mut styles);
            let map = self.counter_style_map(viewport_w, viewport_h);
            if styles.values().any(|s| {
                s.generated
                    .iter()
                    .any(|(_, _, v)| v.counter_content.is_some())
            }) {
                counters::resolve(dom, root, &mut styles, &map);
            }
            // 计数器标记文字：列表项序号按其 list-style-type 的计数器样式生成。
            for style in styles.values_mut() {
                if style.display != Display::ListItem {
                    continue;
                }
                if let ListStyleType::Counter(name) = &style.list_style_type {
                    style.marker_counter = Some(map.marker_text(name, style.marker_ordinal));
                }
            }
        }
        styles
    }

    /// 当前视口下生效的 `@counter-style` 规则组成的样式表。同名规则按
    /// (层, 出现顺序) 取胜者：未分层规则排在全部具名层之后（CSS Cascade 5 §6.4）。
    fn counter_style_map(
        &self,
        viewport_w: f64,
        viewport_h: f64,
    ) -> crate::counter_style::CounterStyleMap {
        let mut active: Vec<(u32, usize, &crate::counter_style::CounterStyleRule)> = self
            .counter_styles
            .iter()
            .enumerate()
            .filter(|(_, (media, _, _))| {
                media
                    .iter()
                    .all(|q| media::matches(q, viewport_w, viewport_h))
            })
            .map(|(order, (_, layer, rule))| (*layer, order, rule))
            .collect();
        active.sort_by_key(|&(layer, order, _)| (layer, order));
        crate::counter_style::CounterStyleMap::with_rules(active.into_iter().map(|(_, _, r)| r))
    }

    fn compute_node(
        &self,
        tree: &CascadeTree<'_>,
        id: NodeId,
        parent_style: &ComputedStyle,
        root_font_size: f64,
        out: &mut BTreeMap<NodeId, ComputedStyle>,
        pseudo: Option<Pseudo>,
    ) -> Option<(generated::Text, ComputedStyle)> {
        let CascadeTree {
            dom,
            viewport_w,
            viewport_h,
            page_scheme,
            anim,
        } = *tree;
        let is_root = pseudo.is_none() && dom.document_element() == Some(id);
        let mut style = if is_root {
            parent_style.clone()
        } else {
            ComputedStyle::inherit_from(parent_style)
        };

        // HTML 旧式 font 呈现提示优先级低于作者样式。字号按 UA 中号计算，
        // 与根元素或祖先的 CSS 字号无关。伪元素只通过继承获得宿主的最终值。
        // 字号提示是关键字（size=3 即 medium），按层叠后的族查表，见下方字号求值。
        let mut declared_keyword = false;
        if pseudo.is_none() && dom.tag_name(id) == Some("font") {
            if let Some(keyword) = dom.attr(id, "size").and_then(legacy_font_size) {
                style.font_size_origin = font_size::SizeOrigin::keyword(keyword);
                declared_keyword = true;
            }
            if let Some(color) = dom.attr(id, "color").and_then(parse_color) {
                style.color = color;
            }
        }

        // HTML §15.4.3：img / iframe 的 width、height 属性映射为 CSS 尺寸提示；
        // canvas 的同名属性是位图固有尺寸，在 images.rs 里读取。最外层 svg 的同名属性是
        // SVG 呈现属性（可带单位与 em），随下面的呈现属性声明进入层叠，见 svg_style.rs。
        if matches!(dom.tag_name(id), Some("img" | "iframe" | "video")) {
            for (name, dimension) in [("width", &mut style.width), ("height", &mut style.height)] {
                if let Some(value) = dom.attr(id, name).and_then(crate::images::hint) {
                    *dimension = value;
                }
            }
        }

        // 处理 HTML `dir="rtl" | "ltr"` 呈现属性（优先级等同低层作者提示，会被 CSS direction 覆盖）。
        if let Some(dir) = dom.attr(id, "dir").filter(|_| pseudo.is_none()) {
            if dir.eq_ignore_ascii_case("rtl") {
                style.direction = Direction::Rtl;
            } else if dir.eq_ignore_ascii_case("ltr") {
                style.direction = Direction::Ltr;
            }
        }
        // `dir=auto` 与不带 dir 的 `<bdi>` 按 HTML「方向性」算法取内容首个强字符，
        // 再按 Chromium html.css 设置 `unicode-bidi` 的 UA 初值（会被作者样式覆盖）。
        if pseudo.is_none() {
            crate::writing_modes::apply_html_bidi_defaults(dom, id, &mut style);
        }

        // CSS Cascade 5 §6：每条声明独立按 (priority_band, layer_rank, specificity, order, decl_idx) 排序。
        // priority_band 见 BAND_* 常量：UA 普通 < 作者普通 < 行内普通 < 动画 < 作者 !important
        // < 行内 !important < UA !important < 过渡。
        // SVG 呈现属性：作者层、最低层级、特异性 0，排在所有作者规则之前（CSS Cascade 5 §6.4.1）。
        // 先于样式表规则入流，稳定排序保证与同键规则相等时仍在前面。
        let svg_hints = if pseudo.is_none() {
            svg_style::presentation(dom, id)
        } else {
            Vec::new()
        };
        let mut decl_stream: Vec<(DeclKey, &str, &str)> = Vec::new();
        for (di, (key, value)) in svg_hints.iter().enumerate() {
            decl_stream.push((
                (BAND_AUTHOR, PRESENTATIONAL_HINT_LAYER, (0, 0, 0), 0, di),
                key,
                value.as_str(),
            ));
        }
        for rule in &self.rules {
            if rule.pseudo == pseudo
                && rule
                    .media
                    .iter()
                    .all(|q| media::matches(q, viewport_w, viewport_h))
                && matches_selector(dom, id, &rule.selector)
            {
                for (di, d) in rule.decls.iter().enumerate() {
                    let (band, layer_rank) = rule_band(rule.origin, d.important, rule.layer);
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
            .filter(|_| pseudo.is_none())
            .map(parse_declarations)
            .unwrap_or_default();
        for (di, d) in inline_decls.iter().enumerate() {
            let band = if d.important {
                BAND_INLINE_IMPORTANT
            } else {
                BAND_INLINE
            };
            decl_stream.push((
                (band, UNLAYERED, (0, 0, 0), usize::MAX, di),
                d.key.as_str(),
                d.value.as_str(),
            ));
        }
        // HTML §15.3.8 表格与 `<img align>` 的呈现提示：作者来源、特异性零、排在所有作者声明之前。
        let table_hints = if pseudo.is_none() {
            table_hints::hints(dom, id)
        } else {
            Vec::new()
        };
        for (di, (key, value)) in table_hints.iter().enumerate() {
            decl_stream.push((
                (BAND_AUTHOR, PRESENTATIONAL_HINT_LAYER, (0, 0, 0), 0, di),
                *key,
                value.as_str(),
            ));
        }
        if self.quirks && pseudo.is_none() {
            let (start, end) = quirks::margins(dom, id);
            // 排在 UA 普通声明末尾，优先级低于所有作者层，包括同值的显式 1em。
            let key: DeclKey = (BAND_UA, UNLAYERED, (0, 0, 2), usize::MAX, 0);
            if start {
                decl_stream.push((key, "margin-block-start", "0"));
            }
            if end {
                decl_stream.push((key, "margin-block-end", "0"));
            }
            // quirks.css 追加在 html.css 之后：UA 普通声明，顺序在全部 html.css 规则之后。
            for (di, (specificity, rule, k, v)) in
                quirks_sheet::declarations(dom, id).into_iter().enumerate()
            {
                decl_stream.push((
                    (BAND_UA, UNLAYERED, specificity, usize::MAX / 2 + rule, di),
                    k,
                    v,
                ));
            }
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

        // CSS Fonts 4 §2.8：含 `var()` 的 `font` 简写是 pending-substitution 值，解析期没有展开
        // （font_shorthand.rs）；自定义属性已就绪，这里代入后再展开成长属性，沿用简写的层叠位置。
        let font_expanded: Vec<(DeclKey, &'static str, String)> = decl_stream
            .iter()
            .filter(|&&(_, k, _)| k == "font")
            .filter_map(|&(key, _, raw)| {
                font_shorthand::expand(&resolve_vars(raw, &style.custom_props)).map(|l| (key, l))
            })
            .flat_map(|(key, l)| l.into_iter().map(move |(k, v)| (key, k, v)))
            .collect();
        if decl_stream.iter().any(|&(_, k, _)| k == "font") {
            decl_stream.retain(|&(_, k, _)| k != "font");
            decl_stream.extend(
                font_expanded
                    .iter()
                    .map(|(key, k, v)| (*key, *k, v.as_str())),
            );
            decl_stream.sort_by_key(|&(key, _, _)| key);
        }

        // CSS Animations / Transitions / Web Animations：取样结果作为动画来源与过渡来源的声明插回级联。
        let animated = self.animated_declarations(
            anim,
            (viewport_w, viewport_h),
            id,
            pseudo,
            &decl_stream,
            &style,
            parent_style,
        );
        for (i, (band, k, v)) in animated.iter().enumerate() {
            if k.starts_with("--") {
                style.custom_props.insert(k.clone(), v.clone());
            } else {
                decl_stream.push((
                    (*band, UNLAYERED, (0, 0, 0), usize::MAX, i),
                    k.as_str(),
                    v.as_str(),
                ));
            }
        }
        if !animated.is_empty() {
            decl_stream.sort_by_key(|&(key, _, _)| key);
        }

        // 第二遍：先应用 `font-size`、`writing-mode`、`direction`，使后续 `em` 与逻辑属性基于最终值计算。
        // 主题属性先于 UA 控件颜色求值，普通作者色仍按原有级联顺序处理。
        for &(_, key, raw) in &decl_stream {
            if key == "color-scheme" {
                if let Some(dark) = color_scheme::used_dark(
                    &resolve_vars(raw, &style.custom_props),
                    parent_style.dark_scheme,
                    page_scheme,
                ) {
                    style.dark_scheme = dark;
                }
            }
        }
        // light-dark() 与系统颜色按本元素的使用配色解析（Blink `UsedColorScheme()`）。
        color_parse::set_dark_scheme(style.dark_scheme);
        // 根元素的 color 初值随配色变化（Blink `DocumentElementUserAgentDeclarations` 的
        // `CSSInitialColorValue`，`InitialColorForColorScheme`），优先级低于一切样式表。
        if is_root {
            style.color = initial_color(style.dark_scheme);
            style.color_exact = None;
        }
        // HTML 链接默认颜色跟随元素的 color-scheme，作者显式颜色仍按后续正常级联覆盖。
        if pseudo.is_none() && is_hyperlink(dom, id) {
            style.color = if style.dark_scheme {
                [158, 158, 255, 255]
            } else {
                [0, 0, 238, 255]
            };
        }
        // 表单控件：按类型与状态注入 UA 声明（html.css / linux.css 中带属性选择器的规则），
        // 排在 UA 标签规则之后、作者声明之前，再记录外观是否被作者样式接手。
        let control = if pseudo.is_none() {
            forms::Kind::of(dom, id)
        } else {
            None
        };
        if let Some(kind) = control {
            let disabled = button::disabled(dom, id);
            for (i, (important, key, value)) in
                forms::ua_declarations(kind, style.dark_scheme, disabled)
                    .into_iter()
                    .enumerate()
            {
                let band = if important {
                    BAND_UA_IMPORTANT
                } else {
                    BAND_UA
                };
                decl_stream.push(((band, UNLAYERED, (0, 1, 1), usize::MAX - 1, i), key, value));
            }
            decl_stream.sort_by_key(|&(key, _, _)| key);
            forms::init(
                &mut style,
                dom,
                id,
                kind,
                decl_stream.iter().filter_map(|&((band, ..), key, val)| {
                    is_author_band(band).then_some((key, val))
                }),
            );
        }
        // 列表框里的 option / optgroup / hr：按配色、禁用与选中状态注入 UA 声明
        // （html.css `select:-internal-list-box ...` 一组规则）。
        if pseudo.is_none() && matches!(dom.tag_name(id), Some("option" | "optgroup" | "hr")) {
            let items = forms::listbox_item_declarations(dom, id, style.dark_scheme);
            if !items.is_empty() {
                for (i, (important, key, value)) in items.into_iter().enumerate() {
                    let band = if important {
                        BAND_UA_IMPORTANT
                    } else {
                        BAND_UA
                    };
                    decl_stream.push(((band, UNLAYERED, (0, 2, 2), usize::MAX - 1, i), key, value));
                }
                decl_stream.sort_by_key(|&(key, _, _)| key);
            }
        }
        // file 输入的上传按钮是 UA 影子里的 `<input type=button>`：先注入它的 UA 声明
        // （html.css 的 input[type=button] 一组与 `::-webkit-file-upload-button`），再和按钮一样
        // 按作者声明决定原生主题是否让位。作者规则经 `::file-selector-button` /
        // `::-webkit-file-upload-button` 命中（rule.pseudo 与本次级联的 pseudo 相同）。
        let file_button = pseudo == Some(Pseudo::FileSelectorButton);
        if file_button {
            let disabled = button::disabled(dom, id);
            for (i, (key, value)) in forms::file_button_declarations(style.dark_scheme, disabled)
                .into_iter()
                .enumerate()
            {
                decl_stream.push((
                    (BAND_UA, UNLAYERED, (0, 1, 1), usize::MAX - 1, i),
                    key,
                    value,
                ));
            }
            decl_stream.sort_by_key(|&(key, _, _)| key);
        }
        if file_button
            || pseudo.is_none()
                && (dom.tag_name(id) == Some("button")
                    || matches!(control, Some(forms::Kind::InputButton | forms::Kind::Color)))
        {
            // color 输入是 kSquareButton 外观：与按钮共用 NativeThemeBase::PaintButton 与 ButtonFace 配色。
            button::Button::init(
                &mut style,
                dom,
                id,
                decl_stream.iter().filter_map(|&((band, ..), key, val)| {
                    is_author_band(band).then_some((key, val))
                }),
            );
        }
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
                    let resolved = if has_metric_unit(&resolved) {
                        FontUnits::new(parent_style, &self.fonts).resolve(&resolved)
                    } else {
                        resolved
                    };
                    let t = resolved.trim();
                    if t.eq_ignore_ascii_case("inherit") || t.eq_ignore_ascii_case("unset") {
                        style.font_size = parent_fs;
                        style.font_size_origin = parent_style.font_size_origin;
                        declared_keyword = false;
                    } else if let Some(keyword) = font_size::Keyword::parse(t).or_else(|| {
                        t.eq_ignore_ascii_case("initial")
                            .then_some(font_size::Keyword::MEDIUM)
                    }) {
                        style.font_size_origin = font_size::SizeOrigin::keyword(keyword);
                        declared_keyword = true;
                    } else if let Some(px) = parse_font_size(t, parent_fs, early_ctx) {
                        // Blink 在计算字号时保存为 float。先收敛到同一精度，避免
                        // 25px × 1.15em 的双精度尾差把后续边距向下截到 28.734375px。
                        style.font_size = f64::from(px as f32);
                        // ch / ex 已换算成 px，「是否跟随父字号」按换算前的写法判断。
                        let source = resolve_vars(raw_v, &style.custom_props);
                        let relative = font_size::is_font_relative_length(&source)
                            || source.trim().ends_with('%')
                            || ["larger", "smaller"]
                                .iter()
                                .any(|k| source.trim().eq_ignore_ascii_case(k));
                        style.font_size_origin =
                            font_size::SizeOrigin::derived(parent_style.font_size_origin, relative);
                        declared_keyword = false;
                    }
                }
                "font-family"
                | "font-weight"
                | "font-size-adjust"
                | "font-variation-settings"
                | "color" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    apply_declaration(&mut style, parent_style, k, &resolved, early_ctx);
                }
                "writing-mode" => {
                    let resolved = resolve_vars(raw_v, &style.custom_props);
                    if let Some((wm, sideways)) =
                        crate::writing_modes::parse_writing_mode(&resolved)
                    {
                        style.writing_mode = wm;
                        style.sideways = sideways;
                    } else if resolved.trim().eq_ignore_ascii_case("inherit") {
                        style.writing_mode = parent_style.writing_mode;
                        style.sideways = parent_style.sideways;
                    }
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

        style.font_size = f64::from(font_size::resolve(
            style.font_size as f32,
            style.font_size_origin,
            declared_keyword,
            style.font_monospace,
            parent_style.font_monospace,
            self.quirks,
        ));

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

        // 第三遍：先用字体度量换算 ch/ex，再求值边距、宽度和数学表达式。
        let mut units = None;
        for &((band, ..), k, raw_v) in &decl_stream {
            if !matches!(
                k,
                "font-size"
                    | "writing-mode"
                    | "direction"
                    | "font-family"
                    | "font-weight"
                    | "font-variation-settings"
                    | "font-size-adjust"
                    | "color"
            ) && !k.starts_with("--")
            {
                let mut resolved = resolve_vars(raw_v, &style.custom_props);
                if has_metric_unit(&resolved) {
                    let metrics = units.get_or_insert_with(|| FontUnits::new(&style, &self.fonts));
                    resolved = metrics.resolve(&resolved);
                }
                apply_declaration(&mut style, parent_style, k, &resolved, len_ctx);
                if band == BAND_UA && k == "border" {
                    if let Some(button) = style.button {
                        button.border(&mut style);
                    }
                }
            }
        }

        style.finish_box_values(parent_style);
        // LayoutTheme::AdjustStyle：控件的显示类型、内边距 / 边框重置与行高锁定。
        forms::adjust(&mut style);
        style.resolve_box_colors();
        // CSS Display §2.7：绝对/固定定位会把行内外部显示类型块化。这里在级联
        // 结束后统一处理，伪元素和普通元素的 transform 判定才与实际定位盒一致。
        style.original_display_inline = matches!(
            style.display,
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::Ruby
        );
        if style.position.out_of_flow() {
            style.display = match style.display {
                Display::Inline | Display::InlineBlock => Display::Block,
                Display::InlineFlex => Display::Flex,
                other => other,
            };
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

        if pseudo.is_none() {
            for &child in &dom.node(id).children {
                if matches!(dom.node(child).kind, NodeKind::Element { .. }) {
                    self.compute_node(tree, child, &style, cur_root_fs, out, None);
                }
            }
            // 伪元素以宿主为继承来源，独立级联，不复制宿主的行内声明。
            if style.display != Display::None
                && !matches!(
                    dom.tag_name(id),
                    Some("img" | "br" | "input" | "iframe" | "video")
                )
            {
                // ::marker 样式和内容均在排版时解析，不向文档树添加节点。
                for kind in [Pseudo::Before, Pseudo::After, Pseudo::Marker] {
                    if kind == Pseudo::Marker && style.display != Display::ListItem {
                        continue;
                    }
                    if self
                        .rules
                        .iter()
                        .any(|r| r.pseudo == Some(kind) && matches_selector(dom, id, &r.selector))
                    {
                        if let Some((text, computed)) =
                            self.compute_node(tree, id, &style, cur_root_fs, out, Some(kind))
                        {
                            style.generated.push((kind, text, computed));
                        }
                    }
                }
            }
            if style.display != Display::None && forms::Kind::of(dom, id) == Some(forms::Kind::File)
            {
                if let Some((text, computed)) = self.compute_node(
                    tree,
                    id,
                    &style,
                    cur_root_fs,
                    out,
                    Some(Pseudo::FileSelectorButton),
                ) {
                    style
                        .generated
                        .push((Pseudo::FileSelectorButton, text, computed));
                }
            }
        }
        // 实际字号与计算值分离，不能把校正后的尺寸再应用给后代或 em。
        if style.font_size_adjust.is_some() {
            style.font_size = units
                .unwrap_or_else(|| FontUnits::new(&style, &self.fonts))
                .used_size;
        }
        if let Some(weight) = style.weight_axis {
            style.font_weight = weight;
        }
        if style.legacy_break_word {
            style.overflow_wrap = OverflowWrap::Anywhere;
        }
        if pseudo == Some(Pseudo::FileSelectorButton) {
            // 影子按钮没有生成内容，文字由 forms 影子展开写入。
            return Some((generated::Text::default(), style));
        }
        if pseudo.is_some() {
            let value = decl_stream
                .iter()
                .rev()
                .find(|(_, k, _)| *k == "content")
                .map(|(_, _, v)| *v);
            let raw = resolve_vars(value.unwrap_or("normal"), &style.custom_props);
            let text = if pseudo == Some(Pseudo::Marker) {
                match raw.trim().to_ascii_lowercase().as_str() {
                    "normal" | "initial" | "unset" => generated::Text::default(),
                    "none" => {
                        style.marker_override = true;
                        generated::Text::default()
                    }
                    _ => {
                        let content = generated::text(&raw, dom, id, &mut generated::Pending)?;
                        style.marker_override = true;
                        content
                    }
                }
            } else {
                generated::text(&raw, dom, id, &mut generated::Pending)?
            };
            if generated::needs_resolution(&raw) {
                style.counter_content = Some(raw);
            }
            return Some((text, style));
        }
        out.insert(id, style);
        None
    }
}

impl StyleEngine {
    /// 元素（或伪元素）上 CSS 动画、脚本动画与脚本触发过渡的取样结果：`(来源段, 属性, 值)`。
    #[allow(clippy::too_many_arguments)]
    fn animated_declarations(
        &self,
        anim: &animation::TreeState,
        (vw, vh): (f64, f64),
        id: NodeId,
        pseudo: Option<Pseudo>,
        decl_stream: &[(DeclKey, &str, &str)],
        style: &ComputedStyle,
        parent: &ComputedStyle,
    ) -> Vec<(u8, String, String)> {
        let pseudo_name = match pseudo {
            None => "",
            Some(Pseudo::Before) => "::before",
            Some(Pseudo::After) => "::after",
            Some(Pseudo::Marker) => "::marker",
            Some(Pseudo::FileSelectorButton) => "::file-selector-button",
        };
        let has_css = decl_stream
            .iter()
            .any(|(_, k, _)| k.starts_with("animation") || k.starts_with("-webkit-animation"));
        if !has_css && !anim.has_script_animations(id) {
            return Vec::new();
        }
        let cascaded: Vec<(u8, &str, String)> = decl_stream
            .iter()
            .map(|&((band, ..), k, v)| (band, k, resolve_vars(v, &style.custom_props)))
            .collect();
        let el = animation::Element {
            node: id,
            pseudo: pseudo_name,
            cascaded: &cascaded,
            normal_max: BAND_INLINE,
            current_color: style.color,
            parent_color: parent.color,
            parent_font_size: parent.font_size,
        };
        let media_ok = |conds: &[String]| conds.iter().all(|q| media::matches(q, vw, vh));
        let out = animation::compute(&self.keyframes, &media_ok, anim, &el);
        out.animation
            .into_iter()
            .map(|(k, v)| (BAND_ANIMATION, k, v))
            .chain(
                out.transition
                    .into_iter()
                    .map(|(k, v)| (BAND_TRANSITION, k, v)),
            )
            .collect()
    }
}

/// CSS Fonts 4 §4.5：单点、闭区间与尾部通配符。任一项非法时整条描述符无效。
fn parse_unicode_ranges(value: &str) -> Option<Vec<(u32, u32)>> {
    fn scalar(text: &str) -> Option<u32> {
        if !(1..=6).contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(text, 16)
            .ok()
            .filter(|&n| n <= 0x10ffff)
    }
    value
        .split(',')
        .map(|entry| {
            let text = entry.trim();
            let digits = text
                .strip_prefix("U+")
                .or_else(|| text.strip_prefix("u+"))?;
            let (lo, hi) = if let Some((lo, hi)) = digits.split_once('-') {
                (scalar(lo)?, scalar(hi)?)
            } else if digits.ends_with('?') {
                let prefix = digits.trim_end_matches('?');
                let wild = digits.len() - prefix.len();
                if digits.len() > 6 || wild > 5 {
                    return None;
                }
                let start = if prefix.is_empty() {
                    0
                } else {
                    scalar(prefix)?
                };
                let size = 1u32 << (wild * 4);
                (start * size, (start + 1) * size - 1)
            } else {
                let cp = scalar(digits)?;
                (cp, cp)
            };
            (lo <= hi && hi <= 0x10ffff).then_some((lo, hi))
        })
        .collect()
}

/// 按 CSS Fonts 4 §4.3 / §4.5 解析单个 `@font-face` 规则：
/// 依次尝试 `src` 列表中的各个 `url(...)` 候选源，遇到远程 URL、文件缺失或不支持格式时跳过
/// 并尝试下一个源；全部失败时视为该 face 不可用（不注册、不覆盖已有面、不中断文档渲染）。
fn load_font_face_rule(body: &str, css_dir: &Path, fonts: &mut FontRegistry) {
    let decls = parse_declarations(body);
    let mut family: Option<String> = None;
    let mut src_val: Option<String> = None;
    let mut ranges = Vec::new();
    let mut descriptors: [Option<String>; 3] = [None, None, None];
    for d in decls {
        if let Some(slot) = ["font-weight", "font-stretch", "font-style"]
            .iter()
            .position(|k| d.key == *k)
        {
            descriptors[slot] = Some(d.value);
        } else if d.key == "font-family" {
            let unq = unquote(&d.value);
            if !unq.is_empty() {
                family = Some(unq.to_owned());
            }
        } else if d.key == "src" {
            src_val = Some(d.value);
        } else if d.key == "unicode-range" {
            if let Some(parsed) = parse_unicode_ranges(&d.value) {
                ranges = parsed;
            }
        }
    }
    let (Some(fam), Some(src)) = (family, src_val) else {
        return;
    };
    let [weight, stretch, font_style] = &descriptors;
    let caps = crate::fonts::font_match::FontCapabilities::from_descriptors(
        weight.as_deref(),
        stretch.as_deref(),
        font_style.as_deref(),
    );
    for url in extract_src_urls(&src) {
        if is_data_url(&url) {
            if let Ok(data) = parse_data_url(&url) {
                if fonts
                    .load_bytes_with_capabilities(&fam, data.bytes, &ranges, caps)
                    .is_ok()
                {
                    return;
                }
            }
            continue;
        }
        if is_remote_or_unsupported_scheme(&url) {
            continue;
        }
        let font_path = resolve_local_path(css_dir, &url);
        if fonts
            .load_file_with_capabilities(&fam, &font_path, &ranges, caps)
            .is_ok()
        {
            return;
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

/// Chromium UA 默认样式表核心子集（对齐 HTML Living Standard §15.3 / §15.5 与 Chromium html.css）。
const UA_STYLESHEET: &str = r#"
head, title, meta, link, style, script, template, rp { display: none; }
html, body, div, p, form, ul, ol, h1, h2, h3, h4, h5, h6, section, article, main, header, footer, blockquote, pre, details, summary, hr, figure, figcaption, dl, dt, dd, nav, aside { display: block; }
ul, ol, menu, dir { display: block; margin-block-start: 1em; margin-block-end: 1em; padding-inline-start: 40px; }
ul, menu, dir { list-style-type: disc; }
ol { list-style-type: decimal; }
:is(dir, dl, menu, ol, ul) dir, :is(dir, dl, menu, ol, ul) dl, :is(dir, dl, menu, ol, ul) menu, :is(dir, dl, menu, ol, ul) ol, :is(dir, dl, menu, ol, ul) ul { margin-block-start: 0; margin-block-end: 0; }
:is(dir, menu, ol, ul) dir, :is(dir, menu, ol, ul) menu, :is(dir, menu, ol, ul) ul { list-style-type: circle; }
:is(dir, menu, ol, ul) :is(dir, menu, ol, ul) dir, :is(dir, menu, ol, ul) :is(dir, menu, ol, ul) menu, :is(dir, menu, ol, ul) :is(dir, menu, ol, ul) ul { list-style-type: square; }
li { display: list-item; }
q::before { content: open-quote; }
q::after { content: close-quote; }
table { display: table; border-spacing: 2px; box-sizing: border-box; border-color: gray; }
caption { display: table-caption; text-align: center; }
thead { display: table-header-group; vertical-align: middle; border-color: inherit; }
tbody { display: table-row-group; vertical-align: middle; border-color: inherit; }
tfoot { display: table-footer-group; vertical-align: middle; border-color: inherit; }
tr { display: table-row; vertical-align: inherit; border-color: inherit; }
col { display: table-column; }
colgroup { display: table-column-group; }
td, th { display: table-cell; vertical-align: inherit; padding: 1px; }
th { font-weight: 700; text-align: center; }
details > summary:first-of-type { display: list-item; list-style-type: disclosure-closed; list-style-position: inside; }
details[open] > summary:first-of-type { list-style-type: disclosure-open; }
/* HTML §15.3.10 Form controls 与 Chromium html.css：表单控件把 letter-spacing / word-spacing /
   text-transform / text-indent 重置为初始值，不从祖先继承。 */
input, select, textarea { display: inline-block; margin: 0; font-size: 13.333333px; font-weight: 400; font-style: normal; line-height: normal; letter-spacing: normal; word-spacing: normal; text-transform: none; text-indent: 0; text-align: start; }
button { display: inline-block; box-sizing: border-box; padding: 1px 6px; border: 2px outset; text-align: center; text-indent: 0; letter-spacing: normal; word-spacing: normal; text-transform: none; font-size: 13.333333px; font-weight: 400; line-height: normal; }
/* Chromium html.css 的 option / optgroup 通用规则（appearance: auto 取 -internal-auto-base 的第一个值）：
   只在列表框里实际呈现；optgroup 内的选项缩进 20px，嵌套 optgroup 不显示。 */
/* Chromium html.css 的 fieldset / legend；ThreeDFace 在浅色配色下为 #efefef（LayoutTheme::DefaultSystemColor）。 */
fieldset { display: block; margin-inline-start: 2px; margin-inline-end: 2px; border: 2px groove #efefef; padding-block-start: 0.35em; padding-block-end: 0.625em; padding-inline-start: 0.75em; padding-inline-end: 0.75em; min-inline-size: min-content; }
legend { display: block; padding-inline-start: 2px; padding-inline-end: 2px; }
optgroup { font-weight: bolder; display: block; }
option { font-weight: normal; display: block; padding-inline: 2px; padding-block-start: 0; padding-block-end: 1px; white-space: nowrap; min-block-size: 1.2em; }
select optgroup option { padding-inline-start: 20px; font-weight: normal; }
select optgroup optgroup { display: none; }
body { margin: 8px; }
p { margin-block-start: 1em; margin-block-end: 1em; }
h1 { font-size: 2em; font-weight: 700; margin-block-start: 0.67em; margin-block-end: 0.67em; }
h2 { font-size: 1.5em; font-weight: 700; margin-block-start: 0.83em; margin-block-end: 0.83em; }
h3 { font-size: 1.17em; font-weight: 700; margin-block-start: 1em; margin-block-end: 1em; }
h4 { font-weight: 700; margin-block-start: 1.33em; margin-block-end: 1.33em; }
h5 { font-size: 0.83em; font-weight: 700; margin-block-start: 1.67em; margin-block-end: 1.67em; }
h6 { font-size: 0.67em; font-weight: 700; margin-block-start: 2.33em; margin-block-end: 2.33em; }
b, strong { font-weight: 700; }
i, em, address, cite, dfn, var { font-style: italic; }
button { font-style: normal; }
small { font-size: smaller; }
sup { font-size: smaller; vertical-align: super; }
sub { font-size: smaller; vertical-align: sub; }
pre { white-space: pre; }
/* Chromium html.css：`pre, xmp, plaintext, listing { margin: 1__qem 0 }`（标准模式下即 1em）。 */
pre, xmp, plaintext, listing { margin-top: 1em; margin-bottom: 1em; }
/* Chromium html.css：这些元素取 monospace 通用族，字号随之按 13/16 重缩放（见 font_size.rs）。 */
pre, xmp, plaintext, listing, tt, code, kbd, samp { font-family: monospace; }
a:any-link, u { text-decoration: underline; }
s, del { text-decoration: line-through; }
ruby, table { text-indent: 0; }
ruby { display: ruby; }
ruby > rt { display: ruby-text; font-size: 50%; }
iframe { border: 2px inset; }
video { object-fit: contain; }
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
        // 竖排行内轴自上而下：rtl 的起点在底边（`sideways-lr` 已由调用方折算成反向）。
        WritingMode::VerticalRl | WritingMode::VerticalLr => {
            if dir == Direction::Rtl {
                2
            } else {
                0
            }
        }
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
        WritingMode::VerticalRl | WritingMode::VerticalLr => {
            if dir == Direction::Rtl {
                0
            } else {
                2
            }
        }
    }
}

/// 元素自身的行内起点物理边（`sideways-lr` 的行内轴自下而上，见 [`crate::writing_modes::inline_axis_direction`]）。
fn inline_start_of(style: &ComputedStyle) -> usize {
    inline_start_idx(
        style.writing_mode,
        crate::writing_modes::inline_axis_direction(style),
    )
}

/// 元素自身的行内终点物理边。
fn inline_end_of(style: &ComputedStyle) -> usize {
    inline_end_idx(
        style.writing_mode,
        crate::writing_modes::inline_axis_direction(style),
    )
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
    // 图片属性先于 display 类：object-fit 的完整取值在这里解析。
    image_style::apply(style, parent, key, val, ctx)
        || table_style::apply(style, parent, key, val, ctx)
        || visibility::apply(style, parent, key, val)
        || apply_display_declaration(style, parent, key, val)
        || crate::font_features::apply(&mut style.font_variant, &parent.font_variant, key, val)
        || apply_writing_and_font_declaration(style, parent, key, val, ctx)
        || apply_text_declaration(style, parent, key, val, ctx)
        || gradient::apply(style, parent, key, val, ctx)
        || apply_color_declaration(style, parent, key, val)
        || position_style::apply(style, parent, key, val, ctx)
        || stacking_style::apply(style, parent, key, val)
        || overflow_style::apply(style, parent, key, val, ctx)
        || apply_sizing_declaration(style, key, val, ctx)
        || apply_margin_padding_declaration(style, key, val, ctx)
        || apply_border_declaration(style, parent, key, val, ctx)
        || counters::apply(style, key, val)
        || quotes::apply(style, parent, key, val)
        || grid_style::apply(style, parent, key, val, ctx)
        || columns::apply(style, parent, key, val, ctx)
        || hyphenate_style::apply(style, parent, key, val)
        || flex_style::apply(style, parent, key, val, ctx)
        || shape_style::apply(style, parent, key, val, ctx)
        || apply_flex_declaration(style, key, val, ctx)
        || effects::apply(style, parent, key, val, ctx)
        || svg_style::apply(style, parent, key, val, ctx)
        || fx_style::apply(style, parent, key, val, ctx)
        || shadow::apply(style, parent, key, val, ctx)
        || text_shadow::apply(style, parent, key, val, ctx)
        || clip_path::apply(style, parent, key, val, ctx)
        || transform_style::apply(style, parent, key, val, ctx)
        || apply_transform_declaration(style, key, val, ctx)
}

/// `display`、`box-sizing` 与列表标记（CSS Display 3、CSS Box Sizing 3、CSS Lists 3）。返回 `key` 是否属于本类。
fn apply_display_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
) -> bool {
    match key {
        "float" | "clear" => {
            let side = match val.to_ascii_lowercase().as_str() {
                "left" => FloatSide::Left,
                "right" => FloatSide::Right,
                "inline-start" => {
                    if style.direction == Direction::Ltr {
                        FloatSide::Left
                    } else {
                        FloatSide::Right
                    }
                }
                "inline-end" => {
                    if style.direction == Direction::Ltr {
                        FloatSide::Right
                    } else {
                        FloatSide::Left
                    }
                }
                "none" | "initial" | "unset" => FloatSide::None,
                "both" if key == "clear" => FloatSide::Both,
                "inherit" if key == "clear" => parent.clear,
                "inherit" => parent.float,
                _ => return true,
            };
            if key == "clear" {
                style.clear = side;
            } else {
                style.float = side;
            }
        }
        "display" => {
            style.flow_root = val.eq_ignore_ascii_case("flow-root");
            style.overflow_ext.webkit_box = val.eq_ignore_ascii_case("-webkit-box")
                || val.eq_ignore_ascii_case("-webkit-inline-box");
            style.display = match val.to_ascii_lowercase().as_str() {
                "none" => Display::None,
                "block" | "flow-root" => Display::Block,
                "list-item" => Display::ListItem,
                "inline" => Display::Inline,
                "inline-block" => Display::InlineBlock,
                "flex" => Display::Flex,
                "inline-flex" => Display::InlineFlex,
                // 旧式弹性盒：级联结束后再按 -webkit-box-orient / -webkit-line-clamp 调整。
                "-webkit-box" => Display::Flex,
                "-webkit-inline-box" => Display::InlineFlex,
                "grid" | "block grid" => Display::Block,
                "inline-grid" | "inline grid" => Display::InlineBlock,
                "contents" => Display::Contents,
                "ruby" => Display::Ruby,
                "ruby-text" => Display::RubyText,
                _ => return true,
            };
            style.grid.active = matches!(
                val.to_ascii_lowercase().as_str(),
                "grid" | "inline-grid" | "block grid" | "inline grid"
            );
        }
        "box-sizing" => {
            style.box_sizing = match val.to_ascii_lowercase().as_str() {
                "border-box" => BoxSizing::BorderBox,
                "content-box" => BoxSizing::ContentBox,
                _ => style.box_sizing,
            };
        }
        "list-style" | "list-style-type" => {
            if val.eq_ignore_ascii_case("inherit") || val.eq_ignore_ascii_case("unset") {
                style.list_style_type = parent.list_style_type.clone();
                style.marker_string.clone_from(&parent.marker_string);
                if key == "list-style" {
                    style.list_style_position = parent.list_style_position;
                    style.list_style_image.clone_from(&parent.list_style_image);
                }
            } else {
                if key == "list-style" {
                    // 简写把未出现的子属性重置为初始值（disc / outside / none）。
                    style.list_style_type = ListStyleType::Disc;
                    style.marker_string = None;
                    style.list_style_position = ListStylePosition::Outside;
                    style.list_style_image = None;
                }
                for token in split_top_level_ws(val) {
                    if key == "list-style" {
                        if let Some(p) = parse_list_style_position(token) {
                            style.list_style_position = p;
                            continue;
                        }
                        if !token.eq_ignore_ascii_case("none") {
                            if let Some(url) = parse_list_style_image(token) {
                                style.list_style_image = url;
                                continue;
                            }
                        }
                    }
                    if let Some(t) = parse_list_style_type(token) {
                        style.list_style_type = t;
                        style.marker_string = None;
                    } else if token.starts_with(['\'', '"']) {
                        if let Some(text) = generated::literal(token) {
                            style.marker_string = Some(text);
                            style.list_style_type = ListStyleType::None;
                        }
                    }
                }
            }
        }
        "list-style-image" => {
            if val.eq_ignore_ascii_case("inherit") || val.eq_ignore_ascii_case("unset") {
                style.list_style_image.clone_from(&parent.list_style_image);
            } else if val.eq_ignore_ascii_case("initial") {
                style.list_style_image = None;
            } else if let Some(url) = parse_list_style_image(val) {
                style.list_style_image = url;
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
fn parse_font_skew(value: &str, inherited: f64) -> Option<f64> {
    let lower = value.to_ascii_lowercase();
    let mut words = lower.split_ascii_whitespace();
    let result = match (words.next()?, words.next()) {
        ("normal" | "initial", None) => 0.,
        ("inherit" | "unset", None) => inherited,
        // Blink 对缺少斜体面的字体使用四分之一 em 的合成倾斜。
        ("italic" | "oblique", None) => 0.25,
        ("oblique", Some(raw)) => {
            let degrees = if raw == "0" {
                0.
            } else {
                let (number, factor) = [
                    ("deg", 1.),
                    ("grad", 0.9),
                    ("rad", 180. / std::f64::consts::PI),
                    ("turn", 360.),
                ]
                .into_iter()
                .find_map(|(unit, k)| raw.strip_suffix(unit).map(|v| (v, k)))?;
                number.parse::<f64>().ok()? * factor
            };
            if !(-90.0..=90.0).contains(&degrees) {
                return None;
            }
            libm::tan(degrees.clamp(-89., 89.).to_radians())
        }
        _ => return None,
    };
    words.next().is_none().then_some(result)
}

fn apply_writing_and_font_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if crate::fonts::font_match::apply_declaration(
        &mut style.font_match,
        &parent.font_match,
        key,
        val,
    ) {
        return true;
    }
    match key {
        "direction" => {
            if val.eq_ignore_ascii_case("rtl") {
                style.direction = Direction::Rtl;
            } else if val.eq_ignore_ascii_case("ltr") {
                style.direction = Direction::Ltr;
            }
        }
        "writing-mode" => {
            if let Some((wm, sideways)) = crate::writing_modes::parse_writing_mode(val) {
                style.writing_mode = wm;
                style.sideways = sideways;
            }
        }
        "text-orientation" => {
            if let Some(v) =
                crate::writing_modes::parse_text_orientation(val, parent.text_orientation)
            {
                style.text_orientation = v;
            }
        }
        "unicode-bidi" => {
            if let Some(v) = crate::writing_modes::parse_unicode_bidi(val, parent.unicode_bidi) {
                style.unicode_bidi = v;
            }
        }
        "font-family" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.font_family = parent.font_family.clone();
                style.font_monospace = parent.font_monospace;
                return true;
            }
            let tokens = split_top_level(val, b',');
            let stack: Vec<String> = tokens
                .iter()
                .map(|s| unquote(s).to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if !stack.is_empty() {
                style.font_family = stack;
                style.font_monospace = font_size::is_monospace(&tokens);
            }
        }
        "font-style" => {
            if let Some(skew) = parse_font_skew(val, parent.font_skew) {
                style.font_skew = skew;
            }
        }
        "font-synthesis-style" => {
            style.synthesize_style = match val.to_ascii_lowercase().as_str() {
                "none" => false,
                "auto" | "initial" => true,
                "inherit" | "unset" => parent.synthesize_style,
                _ => return true,
            };
        }
        "font-synthesis" => {
            let lower = val.to_ascii_lowercase();
            let parts: Vec<_> = lower.split_ascii_whitespace().collect();
            // font-synthesis 简写同时设置 font-synthesis-small-caps。
            let (synth_style, small_caps) = match &parts[..] {
                ["none"] => (false, false),
                ["inherit" | "unset"] => (
                    parent.synthesize_style,
                    parent.font_variant.synthesis_small_caps,
                ),
                ["initial"] => (true, true),
                keys if !keys.is_empty()
                    && keys.iter().enumerate().all(|(i, k)| {
                        matches!(*k, "style" | "weight" | "small-caps" | "position")
                            && !keys[..i].contains(k)
                    }) =>
                {
                    (keys.contains(&"style"), keys.contains(&"small-caps"))
                }
                _ => return true,
            };
            style.synthesize_style = synth_style;
            style.font_variant.synthesis_small_caps = small_caps;
        }
        "font-weight" => {
            if val.eq_ignore_ascii_case("inherit") {
                style.font_weight = parent.font_weight;
                style.font_match.weight = parent.font_match.weight;
            } else if let Some(weight) =
                crate::fonts::font_match::computed_weight(val, parent.font_match.weight)
            {
                // bolder / lighter 相对父元素的计算值（不含 'wght' 覆盖）。
                style.font_match.weight = weight;
                style.font_weight = (weight.round() as u16).clamp(1, 1000);
            }
        }
        "font-variation-settings" => {
            if matches!(val.to_ascii_lowercase().as_str(), "inherit" | "unset") {
                style.weight_axis = parent.weight_axis;
            } else if let Some(axis) = font_units::weight_axis(val) {
                style.weight_axis = axis;
            }
        }
        "font-size-adjust" => {
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "inherit" | "unset" => style.font_size_adjust = parent.font_size_adjust,
                "none" | "initial" => style.font_size_adjust = None,
                s => {
                    let value = s.strip_prefix("ex-height ").unwrap_or(s).trim();
                    if let Ok(n) = value.parse::<f64>() {
                        if n.is_finite() && n >= 0. {
                            style.font_size_adjust = Some(n)
                        }
                    }
                }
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
                "pre" => WhiteSpace::Pre,
                "pre-line" => WhiteSpace::PreLine,
                "pre-wrap" => WhiteSpace::PreWrap,
                "break-spaces" => WhiteSpace::BreakSpaces,
                "inherit" => parent.white_space,
                _ => style.white_space,
            };
        }
        "vertical-align" => {
            style.align_bottom = val.eq_ignore_ascii_case("bottom")
                || val.eq_ignore_ascii_case("inherit") && parent.align_bottom;
            style.align_top = val.eq_ignore_ascii_case("top")
                || val.eq_ignore_ascii_case("inherit") && parent.align_top;
            style.align_text_bottom = val.eq_ignore_ascii_case("text-bottom")
                || val.eq_ignore_ascii_case("inherit") && parent.align_text_bottom;
            style.align_middle = val.eq_ignore_ascii_case("middle")
                || val.eq_ignore_ascii_case("inherit") && parent.align_middle;
            style.align_text_top = val.eq_ignore_ascii_case("text-top")
                || val.eq_ignore_ascii_case("inherit") && parent.align_text_top;
            // 上下标随父字号缩放，正偏移表示基线上移。行盒会容纳偏移后的上下边。
            let shift = match val.to_ascii_lowercase().as_str() {
                "top" | "bottom" | "text-top" | "text-bottom" | "middle" | "baseline"
                | "initial" | "unset" => 0.,
                "super" => parent.font_size / 3. + 1.,
                "sub" => -parent.font_size / 5. - 1.,
                "inherit" => parent.baseline_shift,
                _ => eval_length_px(val, ctx).unwrap_or(style.baseline_shift),
            };
            style.baseline_shift = (shift * 64.).trunc() / 64.;
        }
        "text-wrap-mode" => {
            if val.eq_ignore_ascii_case("nowrap") {
                style.white_space = WhiteSpace::Nowrap;
            } else if val.eq_ignore_ascii_case("wrap") {
                style.white_space = WhiteSpace::Normal;
            }
        }
        "text-wrap-style" => {
            let lower = val.to_ascii_lowercase();
            style.text_wrap_style = match lower.as_str() {
                "inherit" | "unset" => parent.text_wrap_style,
                "initial" => TextWrapStyle::Auto,
                s => parse_text_wrap_style(s).unwrap_or(style.text_wrap_style),
            };
        }
        // CSS Text 4 简写 `text-wrap = <'text-wrap-mode'> || <'text-wrap-style'>`：省略的
        // 分量取初始值（`wrap` / `auto`）。非法值整条声明作废。
        "text-wrap" => {
            let lower = val.to_ascii_lowercase();
            match lower.as_str() {
                "inherit" | "unset" => {
                    style.white_space = parent.white_space;
                    style.text_wrap_style = parent.text_wrap_style;
                }
                "initial" => {
                    style.white_space = WhiteSpace::Normal;
                    style.text_wrap_style = TextWrapStyle::Auto;
                }
                s => {
                    let mut mode: Option<bool> = None;
                    let mut wrap_style: Option<TextWrapStyle> = None;
                    let mut valid = true;
                    for token in s.split_ascii_whitespace() {
                        match (token, parse_text_wrap_style(token)) {
                            ("wrap", _) if mode.is_none() => mode = Some(true),
                            ("nowrap", _) if mode.is_none() => mode = Some(false),
                            (_, Some(v)) if wrap_style.is_none() => wrap_style = Some(v),
                            _ => valid = false,
                        }
                    }
                    if valid && (mode.is_some() || wrap_style.is_some()) {
                        // 与 `text-wrap-mode` 同一映射：nowrap 禁止软换行，wrap 恢复默认。
                        style.white_space = if mode == Some(false) {
                            WhiteSpace::Nowrap
                        } else {
                            WhiteSpace::Normal
                        };
                        style.text_wrap_style = wrap_style.unwrap_or(TextWrapStyle::Auto);
                    }
                }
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
            // CSS Text §5：旧 break-word 强制 anywhere，但不会改写 overflow-wrap 的继承值。
            let (mode, legacy) = match val.to_ascii_lowercase().as_str() {
                "normal" | "initial" => (WordBreak::Normal, false),
                "break-word" => (WordBreak::Normal, true),
                "keep-all" => (WordBreak::KeepAll, false),
                "break-all" => (WordBreak::BreakAll, false),
                "inherit" | "unset" => (parent.word_break, parent.legacy_break_word),
                _ => return true,
            };
            style.word_break = mode;
            style.legacy_break_word = legacy;
        }
        "overflow-wrap" | "word-wrap" => {
            style.overflow_wrap = match val.to_ascii_lowercase().as_str() {
                "normal" => OverflowWrap::Normal,
                "break-word" => OverflowWrap::BreakWord,
                "anywhere" => OverflowWrap::Anywhere,
                _ => style.overflow_wrap,
            };
        }
        "ruby-align" => {
            style.ruby_align = match val.to_ascii_lowercase().as_str() {
                "start" => RubyAlign::Start,
                "center" => RubyAlign::Center,
                "space-between" => RubyAlign::SpaceBetween,
                "space-around" | "initial" => RubyAlign::SpaceAround,
                "inherit" | "unset" => parent.ruby_align,
                _ => style.ruby_align,
            };
        }
        "ruby-overhang" => {
            style.ruby_overhang = match val.trim().to_ascii_lowercase().as_str() {
                "auto" | "initial" => RubyOverhang::Auto,
                "none" | "spaces" => RubyOverhang::Spaces,
                "inherit" | "unset" => parent.ruby_overhang,
                _ => style.ruby_overhang,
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
                "space-first" => TextSpacingTrim::SpaceFirst,
                "trim-start" => TextSpacingTrim::TrimStart,
                _ => style.text_spacing_trim,
            };
        }
        "text-autospace" => {
            style.text_autospace = match val.to_ascii_lowercase().as_str() {
                "normal" => TextAutospace::Normal,
                "no-autospace" => TextAutospace::NoAutospace,
                _ => style.text_autospace,
            };
        }
        "text-justify" => {
            style.text_justify = match val.to_ascii_lowercase().as_str() {
                "auto" => TextJustify::Auto,
                "none" => TextJustify::None,
                "inter-word" => TextJustify::InterWord,
                "inter-character" | "distribute" => TextJustify::InterCharacter,
                _ => style.text_justify,
            };
        }
        "text-emphasis"
        | "text-emphasis-style"
        | "text-emphasis-color"
        | "text-emphasis-position" => {
            emphasis_style::apply(style, parent, key, val);
        }
        "text-indent" => {
            if val.eq_ignore_ascii_case("initial") {
                style.text_indent = LengthPercentage::ZERO;
            } else if val.eq_ignore_ascii_case("inherit") || val.eq_ignore_ascii_case("unset") {
                style.text_indent = parent.text_indent.clone();
            } else if let Some(indent) = parse_length_percentage(val, ctx) {
                style.text_indent = indent;
            }
        }
        "tab-size" => {
            let lower = val.trim().to_ascii_lowercase();
            match lower.as_str() {
                "initial" => style.tab_size = TabSize::default(),
                "inherit" | "unset" => style.tab_size = parent.tab_size,
                v => {
                    // 非负 `<number>` 为空格宽度的倍数，否则为非负 `<length>`；负值整条作废。
                    if let Ok(n) = v.parse::<f64>() {
                        if n >= 0.0 {
                            style.tab_size = TabSize {
                                value: n,
                                spaces: true,
                            };
                        }
                    } else if let Some(px) = eval_length_px(v, ctx).filter(|px| *px >= 0.0) {
                        style.tab_size = TabSize {
                            value: px,
                            spaces: false,
                        };
                    }
                }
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
        "text-decoration"
        | "text-decoration-line"
        | "text-decoration-color"
        | "text-decoration-style"
        | "text-decoration-thickness"
        | "text-underline-position"
        | "text-underline-offset"
        | "text-decoration-skip-ink"
        | "-webkit-text-stroke"
        | "-webkit-text-stroke-width"
        | "-webkit-text-stroke-color" => {
            decoration::apply(style, parent, key, val, ctx);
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

/// CSS Color 4：currentColor 在使用值阶段才解析。显式继承时把关键字传给子元素。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CascadedColor {
    Current,
    Absolute([u8; 4]),
    /// 含 currentColor 的颜色函数（`color-mix()`、相对颜色等），使用值阶段按 color 求值。
    Deferred(color_parse::DeferredId),
    /// 已求值的 CSS Color 4 / 5 颜色，保留全精度（量化只在取 8 位值时发生）。
    Exact(color_space::Color),
}

impl CascadedColor {
    fn parse(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("currentcolor") {
            Some(Self::Current)
        } else if let Some(c) = css_colors::named_color(token) {
            // 只有命名颜色与十六进制颜色本身就是 8 位值；颜色函数交给 color_parse 保留全精度
            // （`parse_color` 会把它们量化成 8 位，使 `Exact` 分支永远走不到）。
            Some(Self::Absolute(c))
        } else {
            match color_parse::parse(token)? {
                color_parse::Parsed::Color(c) => Some(Self::Exact(c)),
                color_parse::Parsed::Current => Some(Self::Current),
                color_parse::Parsed::Deferred(id) => Some(Self::Deferred(id)),
            }
        }
    }
    /// 只知道 8 位 currentColor 时的使用值（装饰线、阴影等尚未接入全精度 color 的调用方）。
    fn resolve(self, current: [u8; 4]) -> [u8; 4] {
        match self {
            Self::Current => current,
            Self::Absolute(c) => c,
            _ => self
                .resolve_exact(color_space::Color::from_rgba8(current))
                .to_rgba8(),
        }
    }

    /// 以全精度 currentColor 求值。
    fn resolve_exact(self, current: color_space::Color) -> color_space::Color {
        match self {
            Self::Current => current,
            Self::Absolute(c) => color_space::Color::from_rgba8(c),
            Self::Deferred(id) => color_parse::resolve_deferred(id, current),
            Self::Exact(c) => c,
        }
    }
}

/// `color` 的初值：深色配色为白色，否则黑色（Blink `InitialColorForColorScheme`）。
fn initial_color(dark: bool) -> [u8; 4] {
    if dark {
        [255, 255, 255, 255]
    } else {
        [0, 0, 0, 255]
    }
}

impl ComputedStyle {
    /// 作为表格单元格参与表格布局的盒：表格角色为单元格，且不是浮动或绝对 / 固定定位
    /// （那两种情形按 CSS Display 3 §2.7 块级化，不再是单元格）。
    pub(crate) fn is_in_flow_table_cell(&self) -> bool {
        self.table.role == TableRole::Cell
            && self.float == FloatSide::None
            && !self.position.out_of_flow()
    }

    /// `color` 的全精度值（`currentColor`）。8 位 `color` 被别处改写过时退回 8 位值。
    pub(crate) fn current_color(&self) -> color_space::Color {
        match self.color_exact {
            Some((exact, quantized)) if quantized == self.color => exact,
            _ => color_space::Color::from_rgba8(self.color),
        }
    }

    /// 以全精度 currentColor 求一个颜色属性的使用值（全精度）。
    fn used_exact(&self, c: CascadedColor) -> color_space::Color {
        c.resolve_exact(self.current_color())
    }

    /// 以全精度 currentColor 求一个颜色属性的使用值，量化为直通 RGBA8。
    /// 级联末尾的盒值收尾：溢出计算值，以及外边距 / 内边距 / 边框宽度的计算值。
    /// CSS Backgrounds 3 §3.3：border-style 为 none/hidden 时 border-width 计算值为 0；
    /// 对齐 Blink `LayoutUnit(float)`：盒模型确定长度按 1/64 CSS px 截断量化。
    /// 元素级联与表单控件 UA 影子元素的合成样式（forms_widgets.rs）共用这一处。
    pub(crate) fn finish_box_values(&mut self, parent: &ComputedStyle) {
        self.compute_overflow();
        self.finish_overflow_extras(parent);
        for edge in &mut self.margin {
            *edge = quantize(*edge);
        }
        for edge in &mut self.padding {
            *edge = quantize(*edge);
        }
        for i in 0..4 {
            let w = if self.border_style_visible[i] {
                clamp_line_width(self.border_raw_width[i])
            } else {
                0.0
            };
            self.border_width[i] = quantize(w);
        }
    }

    /// 边框色（首条非零宽边框的颜色）与背景色的使用值。
    pub(crate) fn resolve_box_colors(&mut self) {
        let first = self.border_width.iter().position(|w| *w > 0.).unwrap_or(0);
        self.border_color = self.used(self.border_paint[first]);
        self.background_color = self.used(self.background_paint);
    }

    fn used(&self, c: CascadedColor) -> [u8; 4] {
        match c {
            CascadedColor::Absolute(rgba) => rgba,
            CascadedColor::Current => self.color,
            _ => self.used_exact(c).to_rgba8(),
        }
    }

    /// 文字填色独立于 color；透明字形仍参与排版，后代和伪元素的 currentColor 也不变。
    pub(crate) fn glyph_color(&self) -> [u8; 4] {
        self.used(self.text_fill)
    }

    /// 文字填色的绘制源（见 [`paint_color`]）。
    pub(crate) fn glyph_paint(&self) -> paint_color::PaintColor {
        paint_color::PaintColor::from_color(self.used_exact(self.text_fill))
    }

    /// 背景色的绘制源（见 [`paint_color`]）。
    pub(crate) fn background_paint_color(&self) -> paint_color::PaintColor {
        paint_color::PaintColor::from_color(self.used_exact(self.background_paint))
    }

    /// 文字装饰线的颜色（量化值与光栅流水线源色），currentColor 取全精度。
    pub(crate) fn decoration_paint(&self) -> ([u8; 4], Option<[f32; 4]>) {
        let c = self.decoration.cascaded_color();
        (
            self.used(c),
            paint_color::PaintColor::from_color(self.used_exact(c)).source,
        )
    }

    /// `-webkit-text-stroke` 的宽度、颜色与光栅流水线源色；宽度不为正时为 `None`。
    pub(crate) fn text_stroke_paint(&self) -> Option<(f64, [u8; 4], Option<[f32; 4]>)> {
        let (width, c) = self.decoration.stroke.cascaded()?;
        Some((
            width,
            self.used(c),
            paint_color::PaintColor::from_color(self.used_exact(c)).source,
        ))
    }

    /// 各边边框颜色的「量化色 → 光栅流水线源色」表，供 [`crate::frame::Scene::fill_paint_sources`]
    /// 给边框展开出的盒与描边补源色。
    ///
    /// - 立体线型（inset / outset / groove / ridge）的明暗按 Blink `Color::Dark` / `Light` 在 8 位
    ///   分量上计算，结果总在色域内，不进表。
    /// - 各可见边同色时，Blink `BoxBorderPainter` 的快速路径以该色（含透明度）直接
    ///   `FillDRRect`，进表。
    /// - 各边不同色时，Blink 走 `PaintOpacityGroup`：半透明的边在透明图层里用不透明的颜色画，
    ///   图层再乘透明度，引擎的分色带与之在旧式绘制器下结果相同，只有不透明的颜色进表
    ///   （不透明时光栅流水线与旧式绘制器的量化相同）。
    pub(crate) fn border_source_table(&self) -> Vec<([u8; 4], [f32; 4])> {
        let visible: Vec<usize> = (0..4)
            .filter(|&i| self.border_width[i] > 0. && self.border_style_visible[i])
            .collect();
        let uniform = visible
            .iter()
            .all(|&i| self.border_paint[i] == self.border_paint[visible[0]]);
        visible
            .into_iter()
            .filter(|&i| !self.border_line[i].three_d())
            .filter_map(|i| {
                let c = self.border_paint[i];
                let source = paint_color::PaintColor::from_color(self.used_exact(c)).source?;
                (uniform || source[3] >= 1.).then(|| (self.used(c), source))
            })
            .collect()
    }

    /// 元素的使用配色是否为深色（`color-scheme`）。
    pub(crate) fn dark_color_scheme(&self) -> bool {
        self.dark_scheme
    }

    /// `accent-color` 的使用值；`auto` 返回 `None`，由控件绘制取平台默认强调色。
    /// 引擎尚未绘制表单控件，目前只有样式层使用它。
    #[allow(dead_code)]
    pub(crate) fn used_accent_color(&self) -> Option<[u8; 4]> {
        self.accent_color.map(|c| self.used(c))
    }

    /// 每条边最终用于绘制的颜色，依次为上、右、下、左。inset / outset 按 Blink
    /// `CalculateBorderStyleColor` 改色：inset 的上、左边与 outset 的右、下边取暗色，其余取亮色。
    /// 这两种线型的颜色是 currentColor 时，Blink `ComputedStyleUtils::BorderSideColor`
    /// 以 rgb(238, 238, 238) 为基色，而不是 color 属性。
    pub fn border_colors(&self) -> [[u8; 4]; 4] {
        std::array::from_fn(|i| {
            let top_left = i == 0 || i == 3;
            let bevel = |shadow: bool| {
                button::shade(self.border_paint[i].resolve(BEVEL_CURRENT_COLOR), shadow)
            };
            match self.border_bevel[i] {
                Bevel::Flat => self.used(self.border_paint[i]),
                Bevel::Inset => bevel(top_left),
                Bevel::Outset => bevel(!top_left),
            }
        })
    }

    /// 每条边交给帧的绘制参数，依次为上、右、下、左：未计明暗的颜色、线型，以及该边在局部
    /// 坐标里是否为上边或左边。明暗由帧按 Blink `CalculateBorderStyleColor` 逐段计算，因为
    /// groove / ridge 的一条边内外两半分别取暗色和亮色。立体线型（inset / outset / groove /
    /// ridge）的颜色是 currentColor 时，Blink `ComputedStyleUtils::BorderSideColor` 以
    /// rgb(238, 238, 238) 为基色。
    pub fn border_edges(&self) -> [BorderEdge; 4] {
        std::array::from_fn(|i| {
            let line = self.border_line[i];
            // 非立体线型的 currentColor 取全精度（与背景、文字一致）；立体线型以 rgb(238,238,238) 为基色。
            let color = if line.three_d() {
                self.border_paint[i].resolve(BEVEL_CURRENT_COLOR)
            } else {
                self.used(self.border_paint[i])
            };
            BorderEdge {
                color,
                line,
                top_left: i == 0 || i == 3,
            }
        })
    }

    /// 各边 `border-*-style` 的计算值关键字（CSSOM 序列化用），由绘制用的同一份状态
    /// （`border_style_visible` / `border_hidden` / `border_line`）派生，不另存一份。
    pub fn border_style_keyword(&self, side: usize) -> BorderLineStyle {
        if self.border_style_visible[side] {
            BorderLineStyle::from(self.border_line[side])
        } else if self.border_hidden[side] {
            BorderLineStyle::Hidden
        } else {
            BorderLineStyle::None
        }
    }

    /// `font-style` 的计算值（CSSOM 序列化用），由字体匹配用的同一份状态（`font_match` 的
    /// 斜度与 `italic` 关键字）派生。
    pub fn font_style_keyword(&self) -> FontStyleKeyword {
        if self.font_match.italic_keyword {
            FontStyleKeyword::Italic
        } else if self.font_match.slope == 0. {
            FontStyleKeyword::Normal
        } else {
            FontStyleKeyword::Oblique(f64::from(self.font_match.slope))
        }
    }

    /// Blink `BorderEdge` 的线型（渗色规避用）：`none`、`hidden` 或可见线型。
    pub(crate) fn bleed_edge_styles(&self) -> [crate::paint_hints::EdgeStyle; 4] {
        use crate::paint_hints::EdgeStyle;
        std::array::from_fn(|i| {
            if self.border_style_visible[i] {
                EdgeStyle::Line(self.border_line[i])
            } else if self.border_hidden[i] {
                EdgeStyle::Hidden
            } else {
                EdgeStyle::None
            }
        })
    }

    /// 不计 inset / outset 明暗的边框颜色。合并边框模型里 inset / outset 按 ridge / groove
    /// 绘制（CSS 2.2 §17.6.2.1），合并边框尚未接入这两种线型，仍按指定颜色画实线。
    pub(crate) fn border_flat_colors(&self) -> [[u8; 4]; 4] {
        self.border_paint.map(|color| self.used(color))
    }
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
            if matches!(
                val.to_ascii_lowercase().as_str(),
                "inherit" | "currentcolor" | "unset"
            ) {
                style.color = parent.color;
                style.color_exact = parent.color_exact;
            } else if val.eq_ignore_ascii_case("initial") {
                style.color = initial_color(style.dark_scheme);
                style.color_exact = None;
            } else if let Some(c) = CascadedColor::parse(val) {
                // color 里的 currentColor（含颜色函数内的）指父元素的 color，计算值阶段即可求出，
                // 并且用父元素的全精度值。系统颜色（如 LinkText）与 light-dark() 已在解析时按
                // 本元素配色代入。
                let exact = c.resolve_exact(parent.current_color());
                style.color = exact.to_rgba8();
                style.color_exact = Some((exact, style.color));
            }
        }
        "accent-color" => match val.to_ascii_lowercase().as_str() {
            "auto" | "initial" => style.accent_color = None,
            "inherit" | "unset" => style.accent_color = parent.accent_color,
            _ => {
                if let Some(c) = CascadedColor::parse(val) {
                    style.accent_color = Some(c);
                }
            }
        },
        // 参考端不在强制颜色模式下，forced-color-adjust 没有可见效果。
        "forced-color-adjust" => {}
        "-webkit-text-fill-color" => {
            let value = match val.to_ascii_lowercase().as_str() {
                "initial" => Some(CascadedColor::Current),
                "inherit" | "unset" => Some(parent.text_fill),
                _ => CascadedColor::parse(val),
            };
            if let Some(color) = value {
                style.text_fill = color;
            }
        }
        "background" | "background-color" => {
            let color = match val.to_ascii_lowercase().as_str() {
                "inherit" => Some(parent.background_paint),
                "initial" | "unset" => Some(CascadedColor::Absolute([0; 4])),
                "none" if key == "background" => Some(CascadedColor::Absolute([0; 4])),
                _ if key == "background" => {
                    // 颜色只能出现在末层，不能把 url 或渐变参数里的颜色当成底色。
                    let layers = split_top_level(val, b',');
                    layers.last().and_then(|layer| {
                        split_top_level_ws(layer)
                            .into_iter()
                            .find_map(CascadedColor::parse)
                    })
                }
                _ => CascadedColor::parse(val),
            };
            if let Some(c) = color {
                style.background_paint = c;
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
            if val.eq_ignore_ascii_case("max-content") {
                style.width = LengthOrAuto::Auto;
                style.width_max_content = true;
            } else if let Some(l) = parse_length_or_auto(val, ctx) {
                style.width_max_content = false;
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
                    style.width_max_content = false;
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
                    style.width_max_content = false;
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
                let s = inline_start_of(style);
                let e = inline_end_of(style);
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
            let idx = inline_start_of(style);
            apply_margin_side(style, idx, val, ctx);
        }
        "margin-inline-end" => {
            let idx = inline_end_of(style);
            apply_margin_side(style, idx, val, ctx);
        }
        "padding" => {
            if let Some(edges) = parse_box_edges(val, ctx) {
                style.padding = edges;
                style.vertical_padding = [None, None];
            }
        }
        "padding-top" => {
            if let Some(value) = parse_length_percentage(val, ctx) {
                // 纵向百分比内边距也相对包含块的行内尺寸；到块布局时才有可用宽度。
                style.padding[0] = value.resolve(None).max(0.);
                style.vertical_padding[0] = if val.contains('%') { Some(value) } else { None };
            }
        }
        "padding-right" => {
            if let Some(px) = eval_length_px(val, ctx) {
                style.padding[1] = px.max(0.0);
            }
        }
        "padding-bottom" => {
            if let Some(value) = parse_length_percentage(val, ctx) {
                // 纵向百分比内边距也相对包含块的行内尺寸；到块布局时才有可用宽度。
                style.padding[2] = value.resolve(None).max(0.);
                style.vertical_padding[1] = if val.contains('%') { Some(value) } else { None };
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
                let (s, e) = (inline_start_of(style), inline_end_of(style));
                style.padding[s] = s_px.max(0.0);
                style.padding[e] = e_px.max(0.0);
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
                let idx = inline_start_of(style);
                style.padding[idx] = px.max(0.0);
            }
        }
        "padding-inline-end" => {
            if let Some(px) = eval_length_px(val, ctx) {
                let idx = inline_end_of(style);
                style.padding[idx] = px.max(0.0);
            }
        }
        _ => return false,
    }
    true
}

/// 将物理与逻辑边名按声明指定的顺序映射到上、右、下、左。
fn border_sides(name: &str, style: &ComputedStyle) -> Option<([usize; 4], usize)> {
    let wm = style.writing_mode;
    let bs = block_start_idx(wm);
    let be = block_end_idx(wm);
    let (is, ie) = match wm {
        WritingMode::HorizontalTb => (
            inline_start_idx(wm, style.direction),
            inline_end_idx(wm, style.direction),
        ),
        _ if crate::writing_modes::inline_axis_direction(style) == Direction::Rtl => (2, 0),
        _ => (0, 2),
    };
    let side = match name {
        "border" => return Some(([0, 1, 2, 3], 4)),
        "border-block" => return Some(([bs, be, 0, 0], 2)),
        "border-inline" => return Some(([is, ie, 0, 0], 2)),
        "border-top" => 0,
        "border-right" => 1,
        "border-bottom" => 2,
        "border-left" => 3,
        "border-block-start" => bs,
        "border-block-end" => be,
        "border-inline-start" => is,
        "border-inline-end" => ie,
        _ => return None,
    };
    Some(([side; 4], 1))
}

#[derive(Clone, Copy, Default)]
struct Border {
    width: Option<f64>,
    /// (可见, 明暗, 线型, 是否 hidden)。
    visible: Option<(bool, Bevel, BorderLine, bool)>,
    color: Option<CascadedColor>,
}

impl Border {
    fn parse(value: &str, ctx: LengthContext) -> Option<Self> {
        let mut edge = Self::default();
        let tokens = split_top_level_ws(value);
        if tokens.is_empty() {
            return None;
        }
        for tok in tokens {
            if let Some(visible) = parse_border_style(tok) {
                edge.visible.replace(visible).is_none().then_some(())?;
            } else if let Some(width) = parse_border_width_token(tok, ctx) {
                edge.width.replace(width).is_none().then_some(())?;
            } else {
                // 既不是线型也不是线宽的记号必须是颜色，否则整条简写无效。
                let c = CascadedColor::parse(tok)?;
                edge.color.replace(c).is_none().then_some(())?;
            }
        }
        // 简写必须把未出现的子属性重置为初始值。
        edge.width.get_or_insert(3.);
        edge.visible
            .get_or_insert((false, Bevel::Flat, BorderLine::Solid, false));
        edge.color.get_or_insert(CascadedColor::Current);
        Some(edge)
    }
}

/// 先校验完整值列表，再提交到各边。后出现的无效简写不能覆盖已有的有效长写。
fn apply_border_declaration(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !key.starts_with("border") {
        return false;
    }
    let (name, kind) = match key.rsplit_once('-') {
        Some((name, kind @ ("style" | "width" | "color"))) => (name, kind),
        _ => (key, "all"),
    };
    let Some((sides, count)) = border_sides(name, style) else {
        return false;
    };
    let sides = &sides[..count];
    if matches!(
        val.to_ascii_lowercase().as_str(),
        "initial" | "unset" | "inherit"
    ) {
        let inherit = val.eq_ignore_ascii_case("inherit");
        for &side in sides {
            if kind == "width" || kind == "all" {
                style.border_raw_width[side] = if inherit {
                    parent.border_width[side]
                } else {
                    3.
                };
            }
            if kind == "style" || kind == "all" {
                style.border_style_visible[side] = inherit && parent.border_style_visible[side];
                style.border_hidden[side] = inherit && parent.border_hidden[side];
                style.border_bevel[side] = if inherit {
                    parent.border_bevel[side]
                } else {
                    Bevel::Flat
                };
                style.border_line[side] = if inherit {
                    parent.border_line[side]
                } else {
                    BorderLine::Solid
                };
            }
            if kind == "color" || kind == "all" {
                style.border_paint[side] = if inherit {
                    parent.border_paint[side]
                } else {
                    CascadedColor::Current
                };
            }
        }
        return true;
    }
    let mut values = [Border::default(); 4];
    let n = if kind == "all" {
        let Some(edge) = Border::parse(val, ctx) else {
            return true;
        };
        values[0] = edge;
        1
    } else {
        let parts = split_top_level_ws(val);
        if parts.is_empty() || parts.len() > count {
            return true;
        }
        for (edge, tok) in values.iter_mut().zip(&parts) {
            match kind {
                "width" => {
                    let Some(w) = parse_border_width_token(tok, ctx) else {
                        return true;
                    };
                    edge.width = Some(w);
                }
                "style" => {
                    let Some(vis) = parse_border_style(tok) else {
                        return true;
                    };
                    edge.visible = Some(vis);
                }
                _ => {
                    let Some(color) = CascadedColor::parse(tok) else {
                        return true;
                    };
                    edge.color = Some(color);
                }
            }
        }
        parts.len()
    };
    let order = match n {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        _ => [0, 1, 2, 3],
    };
    for (&i, idx) in sides.iter().zip(order) {
        let edge = values[idx];
        if let Some(w) = edge.width {
            style.border_raw_width[i] = w;
        }
        if let Some((v, bevel, line, hidden)) = edge.visible {
            style.border_style_visible[i] = v;
            style.border_hidden[i] = hidden;
            style.border_bevel[i] = bevel;
            style.border_line[i] = line;
        }
        if let Some(c) = edge.color {
            style.border_paint[i] = c;
        }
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
        "row-gap" => {
            if let Some(g) = flex_style::parse_row_gap(val, ctx) {
                style.row_gap = g.as_ref().map_or(0., |g| g.resolve(None).max(0.));
                style.flex_ext.row_gap = g;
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
        "order" => {
            if let Ok(n) = val.parse::<i32>() {
                style.order = n;
            }
        }
        _ => return false,
    }
    true
}

/// 容器类型与变换（CSS Conditional 5、CSS Transforms 1）。返回 `key` 是否属于本类。
fn apply_transform_declaration(
    style: &mut ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "container-type" => {
            let lower = val.to_ascii_lowercase();
            style.container_inline_size = lower.contains("inline-size") || lower == "size";
        }
        "transform" => {
            apply_transform(style, val, ctx);
            transform_style::apply_transform_list(style, val, ctx);
        }
        "transform-origin" => {
            apply_transform_origin(style, val, ctx);
            transform_style::apply_origin_z(style, val, ctx);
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

/// 边框线宽的计算值，对齐 Blink `StyleBuilderConverter::ClampLineWidth`：
/// 大于 0 且小于 1px 的取 1px，其余向下取整到整数 CSS px。`ch` 等字体相对单位
/// 解析出的小数宽度（如 Linux 上 Ahem 20px 的 `1ch` = 19.984375px）同样取整。
/// 对齐 Blink `LayoutUnit(float)`：确定长度按 1/64 CSS px 向零截断量化。
fn quantize(v: f64) -> f64 {
    (v * 64.0).trunc() / 64.0
}

fn clamp_line_width(width: f64) -> f64 {
    if width > 0.0 && width < 1.0 {
        1.0
    } else {
        width.max(0.0).floor()
    }
}

fn parse_border_width_token(tok: &str, ctx: LengthContext) -> Option<f64> {
    match tok.to_ascii_lowercase().as_str() {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => eval_length_px(tok, ctx)
            .filter(|v| *v >= 0. || tok.contains('('))
            .map(|v| v.max(0.0)),
    }
}

/// 线型记号：是否绘制、inset / outset 的明暗方向（供 border_colors 的其他调用方），以及线型。
fn parse_border_style(tok: &str) -> Option<(bool, Bevel, BorderLine, bool)> {
    let flat = |line| Some((true, Bevel::Flat, line, false));
    match tok.to_ascii_lowercase().as_str() {
        "none" => Some((false, Bevel::Flat, BorderLine::Solid, false)),
        "hidden" => Some((false, Bevel::Flat, BorderLine::Solid, true)),
        "solid" => flat(BorderLine::Solid),
        "groove" => flat(BorderLine::Groove),
        "ridge" => flat(BorderLine::Ridge),
        "dotted" => flat(BorderLine::Dotted),
        "dashed" => flat(BorderLine::Dashed),
        "double" => flat(BorderLine::Double),
        "inset" => Some((true, Bevel::Inset, BorderLine::Inset, false)),
        "outset" => Some((true, Bevel::Outset, BorderLine::Outset, false)),
        _ => None,
    }
}

/// 立体边框颜色为 currentColor 时的基色（Blink `BorderSideColor`）。
const BEVEL_CURRENT_COLOR: [u8; 4] = [238, 238, 238, 255];

/// Blink `CalculateBorderStyleColor` 的取色：`dark` 为暗面（inset 的上、左边，outset 的右、下边），
/// 否则为亮面。供帧在绘制 inset / outset / groove / ridge 的每一段时调用。
pub(crate) fn border_shade(color: [u8; 4], dark: bool) -> [u8; 4] {
    button::shade(color, dark)
}

/// CSS Backgrounds 3 §4.2 的 inset / outset：一侧取暗色、另一侧取亮色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bevel {
    Flat,
    Inset,
    Outset,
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
        style.rotated_surface = None;
        return;
    }
    use crate::rotated_surface::Planar;
    let mut ops: Vec<TransformOp> = Vec::new();
    let mut planar: Vec<(usize, Planar)> = Vec::new();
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
            "rotate" | "rotatez" => {
                let Some(angle) = crate::rotated_surface::angle(inner) else {
                    return;
                };
                planar.push((ops.len(), Planar::Rotate(angle)));
            }
            // CSS Transforms 1 §9.1：skew(ax[, ay])、skewX(a)、skewY(a) 即 matrix(1, tan(ay), tan(ax), 1, 0, 0)。
            "skew" | "skewx" | "skewy" => {
                let Some(angles) = split_top_level(inner, b',')
                    .into_iter()
                    .map(crate::rotated_surface::angle)
                    .collect::<Option<Vec<f64>>>()
                else {
                    return;
                };
                let (ax, ay) = match (name.as_str(), angles.as_slice()) {
                    ("skew" | "skewx", [x]) => (*x, 0.),
                    ("skew", [x, y]) => (*x, *y),
                    ("skewy", [y]) => (0., *y),
                    _ => return,
                };
                let (tx, ty) = (libm::tan(ax), libm::tan(ay));
                if !(tx.is_finite() && ty.is_finite()) {
                    return;
                }
                push_planar(&mut ops, &mut planar, [1., ty, tx, 1., 0., 0.]);
            }
            // matrix(a, b, c, d, e, f)：六个逗号分隔的 <number>，平移分量为 px。
            "matrix" => {
                let Some(values) = split_top_level(inner, b',')
                    .into_iter()
                    .map(|a| a.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
                    .collect::<Option<Vec<f64>>>()
                else {
                    return;
                };
                let Ok(m) = <[f64; 6]>::try_from(values) else {
                    return;
                };
                push_planar(&mut ops, &mut planar, m);
            }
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
    if !planar.is_empty() {
        // 旋转、斜切等只在支持的独立表面上接管完整变换序列。其余盒沿用整个声明无效
        // 时的上一条合法声明，不能只应用列表中的平移和缩放。
        style.rotated_surface = Some(Box::new(crate::rotated_surface::Sequence::new(ops, planar)));
    } else if !ops.is_empty() {
        style.rotated_surface = None;
        style.transforms = ops;
    }
}

/// `matrix()` / `skew()` 的结果：轴对齐（`b = c = 0`）的按 `translate(e, f) scale(a, d)` 交给平移与
/// 缩放路径，整棵子树照常变换；其余交给独立表面（见 [`crate::rotated_surface`]）。
fn push_planar(
    ops: &mut Vec<TransformOp>,
    planar: &mut Vec<(usize, crate::rotated_surface::Planar)>,
    m: [f64; 6],
) {
    let [a, b, c, d, e, f] = m;
    if b == 0. && c == 0. {
        ops.push(TransformOp::Translate(
            LengthPercentage::Px(e),
            LengthPercentage::Px(f),
        ));
        if a != 1. || d != 1. {
            ops.push(TransformOp::Scale(a, d));
        }
    } else {
        planar.push((ops.len(), crate::rotated_surface::Planar::Matrix(m)));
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
    let val = val.trim();
    match val.to_ascii_lowercase().as_str() {
        "none" => Some(ListStyleType::None),
        "disc" => Some(ListStyleType::Disc),
        "circle" => Some(ListStyleType::Circle),
        "square" => Some(ListStyleType::Square),
        "disclosure-closed" => Some(ListStyleType::DisclosureClosed),
        "disclosure-open" => Some(ListStyleType::DisclosureOpen),
        "initial" => Some(ListStyleType::Disc),
        // `symbols()` 匿名样式与任意 `<counter-style-name>`；未定义的名字在生成时按 decimal。
        lower if lower.starts_with("symbols(") => {
            crate::counter_style::anonymous(val).map(|_| ListStyleType::Counter(val.to_owned()))
        }
        _ if crate::counter_style::is_custom_ident(val) => Some(ListStyleType::Counter(
            crate::counter_style::normalize_name(val).into_owned(),
        )),
        _ => None,
    }
}

/// `list-style-image`：`none` 或 `url()`。返回 `Some(None)` 表示 none。
fn parse_list_style_image(val: &str) -> Option<Option<std::sync::Arc<str>>> {
    let val = val.trim();
    if val.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let inner = strip_prefix_ci(val, "url(")?.strip_suffix(')')?.trim();
    let url = unquote(inner);
    (!url.is_empty()).then(|| Some(std::sync::Arc::from(url)))
}

fn parse_list_style_position(val: &str) -> Option<ListStylePosition> {
    match val.trim().to_ascii_lowercase().as_str() {
        "outside" => Some(ListStylePosition::Outside),
        "inside" => Some(ListStylePosition::Inside),
        _ => None,
    }
}

/// 解析 `text-wrap-style` 关键字（Blink `css_properties.json5`：auto / balance / pretty / stable）。
fn parse_text_wrap_style(val: &str) -> Option<TextWrapStyle> {
    match val {
        "auto" => Some(TextWrapStyle::Auto),
        "balance" => Some(TextWrapStyle::Balance),
        "pretty" => Some(TextWrapStyle::Pretty),
        "stable" => Some(TextWrapStyle::Stable),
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

fn has_metric_unit(value: &str) -> bool {
    value.as_bytes().windows(3).any(|s| {
        s[0].is_ascii_digit()
            && (s[1..].eq_ignore_ascii_case(b"ch") || s[1..].eq_ignore_ascii_case(b"ex"))
    })
}

fn legacy_font_size(raw: &str) -> Option<font_size::Keyword> {
    let value = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    let mut chars = digits.bytes().take_while(u8::is_ascii_digit).peekable();
    chars.peek()?;
    let size = chars.fold(0i32, |n, c| (n * 10 + i32::from(c - b'0')).min(7));
    let index = match value.as_bytes().first()? {
        b'+' => 3 + size,
        b'-' => 3 - size,
        _ => size,
    }
    .clamp(1, 7);
    Some(font_size::Keyword::from_legacy(index as u8))
}

fn parse_font_size(raw: &str, parent_fs: f64, ctx: LengthContext) -> Option<f64> {
    // 绝对尺寸关键字由调用方按族查表（见 [`font_size`]），这里只处理相对父字号与长度。
    let val = raw.trim();
    if val.eq_ignore_ascii_case("smaller") {
        return Some(parent_fs / 1.2);
    }
    if val.eq_ignore_ascii_case("larger") {
        return Some(parent_fs * 1.2);
    }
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
        "fit-content" => return Some(MaxSize::FitContent),
        _ => {}
    }
    if let Some(cqw) = parse_cqw(val) {
        return (cqw.is_finite() && cqw >= 0.0).then_some(MaxSize::Cqw(cqw));
    }
    if let Some(pct) = val.strip_suffix('%') {
        if let Ok(n) = pct.parse::<f64>() {
            if n.is_finite() && n >= 0.0 {
                return Some(MaxSize::Percent(n));
            }
        }
    }
    // 负的字面长度是无效声明，不可清除前一个有效上限。数学函数合法但
    // 结果越界时则在计算值阶段限到零。
    eval_length_px(val, ctx)
        .filter(|px| px.is_finite() && (*px >= 0.0 || !val.starts_with('-')))
        .map(|px| MaxSize::Px(px.max(0.0)))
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
        let Some((start, open, close)) = first_var(&cur) else {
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

/// 按配对的括号展开 `var(--name, fallback)`（支持任意嵌套如 `var(--a, var(--b, 12px))`）。
fn resolve_vars(value: &str, custom_props: &BTreeMap<String, String>) -> String {
    let mut cur = value.to_owned();
    for _depth in 0..16 {
        let Some((start, open, close)) = first_var(&cur) else {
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

/// 找到第一个独立 var() 的函数名、参数起点和闭括号。先决定是否需要回退，
/// 避免展开无效的备用分支，也不替换 CSS 字符串或其他函数名的一部分。
fn first_var(s: &str) -> Option<(usize, usize, usize)> {
    if !s.contains('(') {
        return None;
    }
    let mut chars = s.char_indices();
    let mut quote = None;
    while let Some((i, ch)) = chars.next() {
        if ch == '\\' {
            chars.next();
        } else if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if matches!(ch, 'v' | 'V')
            && strip_prefix_ci(&s[i..], "var(").is_some()
            && !s[..i].ends_with(|c: char| {
                c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
            })
        {
            let open = i + 4;
            let close = open + find_matching_paren(&s[open..])?;
            return Some((i, open, close));
        }
    }
    None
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
        // CSS Fonts 4 §2.8：`font` 简写在解析期展开成长属性（同 Blink），长属性沿用简写的位置。
        if norm_key == "font" {
            if let Some(longhands) = font_shorthand::expand(val) {
                out.extend(longhands.into_iter().map(|(k, v)| Declaration {
                    key: k.to_owned(),
                    value: v,
                    important,
                }));
                continue;
            }
        }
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
                PseudoClass::Nth(nth) => {
                    let (i, c, t) = nth
                        .filter
                        .iter()
                        .map(|s| s.specificity)
                        .max()
                        .unwrap_or_default();
                    id_cnt += i;
                    cls_cnt += 1 + c;
                    tag_cnt += t;
                }
                PseudoClass::Is(list) | PseudoClass::Not(list) | PseudoClass::Has(list) => {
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
                        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                            if let Some(expr) = nth::Nth::parse(&name, inner) {
                                s.pseudos.push(PseudoClass::Nth(expr));
                            } else {
                                s.unsupported = true;
                            }
                        }
                        "not" | "has" => {
                            let mut alts: Vec<Selector> = Vec::new();
                            let mut bad = false;
                            for part in split_top_level(inner, b',') {
                                let t = part.trim();
                                if t.is_empty() {
                                    bad = true;
                                    break;
                                }
                                let mut sel = parse_selector(t);
                                if name == "has" {
                                    if t.ends_with(['>', '+', '~']) || contains_has(&sel) {
                                        bad = true;
                                        break;
                                    }
                                    // 首个组合器表示当前元素到第一个候选节点的关系。
                                    if let Some((relation, _)) = sel.parts.first_mut() {
                                        *relation = match t.as_bytes()[0] {
                                            b'>' => Combinator::Child,
                                            b'+' => Combinator::NextSibling,
                                            b'~' => Combinator::SubsequentSibling,
                                            _ => Combinator::Descendant,
                                        };
                                    }
                                }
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
                                s.pseudos.push(if name == "has" {
                                    PseudoClass::Has(alts)
                                } else {
                                    PseudoClass::Not(alts)
                                });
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
                        "link" | "any-link" | "-webkit-any-link" => {
                            s.pseudos.push(PseudoClass::Link)
                        }
                        "root" => s.pseudos.push(PseudoClass::Root),
                        "first-child" => s.pseudos.push(PseudoClass::FirstChild),
                        "last-child" => s.pseudos.push(PseudoClass::LastChild),
                        "only-child" => s.pseudos.push(PseudoClass::OnlyChild),
                        "first-of-type" => s.pseudos.push(PseudoClass::FirstOfType),
                        "last-of-type" => s.pseudos.push(PseudoClass::LastOfType),
                        "empty" => s.pseudos.push(PseudoClass::Empty),
                        "disabled" => s.pseudos.push(PseudoClass::Disabled),
                        "enabled" => s.pseudos.push(PseudoClass::Enabled),
                        "checked" => s.pseudos.push(PseudoClass::Checked),
                        "focus" | "focus-visible" => s.pseudos.push(PseudoClass::Focus),
                        "hover" | "active" | "focus-within" | "visited" | "target" => {
                            s.pseudos.push(PseudoClass::Never)
                        }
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

// Selectors 4 禁止嵌套 :has()，包括经 :not() 等函数间接嵌套。
fn contains_has(sel: &Selector) -> bool {
    sel.parts.iter().any(|(_, simple)| {
        simple.pseudos.iter().any(|pseudo| match pseudo {
            PseudoClass::Nth(nth) => nth.filter.iter().any(contains_has),
            PseudoClass::Has(_) => true,
            PseudoClass::Not(alts) | PseudoClass::Is(alts) | PseudoClass::Where(alts) => {
                alts.iter().any(contains_has)
            }
            _ => false,
        })
    })
}

/// 相对选择器以锚元素为起点向前匹配，不允许从锚点以外的祖先开始匹配。
/// 每一步只访问一次候选元素，避免深层后代组合重复枚举相同子树。
fn matches_relative(dom: &DomTree, anchor: NodeId, sel: &Selector) -> bool {
    let mut sources = vec![anchor];
    for (i, (relation, simple)) in sel.parts.iter().enumerate() {
        let mut pending = Vec::new();
        for source in sources.drain(..) {
            match relation {
                Combinator::Child | Combinator::Descendant => {
                    pending.extend_from_slice(&dom.node(source).children)
                }
                Combinator::NextSibling => pending.extend(next_element_sibling(dom, source)),
                Combinator::SubsequentSibling => {
                    if let Some(parent) = dom.node(source).parent {
                        let siblings = &dom.node(parent).children;
                        if let Some(index) = siblings.iter().position(|&sib| sib == source) {
                            pending.extend_from_slice(&siblings[index + 1..]);
                        }
                    }
                }
                Combinator::None => return false,
            }
        }
        let mut visited = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if dom.tag_name(id).is_none() || !visited.insert(id) {
                continue;
            }
            if matches_simple(dom, id, simple) {
                if i + 1 == sel.parts.len() {
                    return true;
                }
                sources.push(id);
            }
            if *relation == Combinator::Descendant {
                pending.extend_from_slice(&dom.node(id).children);
            }
        }
        if sources.is_empty() {
            return false;
        }
    }
    false
}

fn is_hyperlink(dom: &DomTree, id: NodeId) -> bool {
    // 离线布局没有浏览历史；仅判断 HTML 元素和属性，不请求链接目标。
    matches!(dom.tag_name(id), Some("a" | "area" | "link")) && dom.attr(id, "href").is_some()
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
            PseudoClass::Link => is_hyperlink(dom, id),
            PseudoClass::Root => dom.document_element() == Some(id),
            PseudoClass::Nth(expr) => expr.matches(dom, id),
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
            PseudoClass::Focus => button::autofocus(dom, id),
            PseudoClass::Disabled => {
                matches!(
                    tag.as_str(),
                    "button" | "input" | "select" | "textarea" | "fieldset" | "optgroup" | "option"
                ) && button::disabled(dom, id)
            }
            PseudoClass::Enabled => {
                matches!(
                    tag.as_str(),
                    "button" | "input" | "select" | "textarea" | "fieldset" | "optgroup" | "option"
                ) && !button::disabled(dom, id)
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
            PseudoClass::Has(alts) => alts.iter().any(|sel| matches_relative(dom, id, sel)),
            PseudoClass::Checked => forms::matches_checked(dom, id),
            PseudoClass::Never => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// 将相对路径或 `file://` URL 解析为本地文件路径（去除 `?query` / `#fragment` 并解码 `%HH`）。
pub(crate) fn resolve_local_path(base_dir: &Path, href: &str) -> PathBuf {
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

#[path = "css_comments.rs"]
mod css_comments;
use css_comments::strip_css_comments;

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
        // CSS 转义在引号外也有效，例如回退值中的 a\)b。
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if let Some(q) = quote {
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
            .compute_tree_with_viewport(&dom, 800.0, 600.0);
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
        for (mode, expected, end) in [
            ("horizontal-tb", [2.0, 0.0, 3.0, 0.0], 2),
            ("vertical-rl", [0.0, 2.0, 0.0, 3.0], 3),
            ("vertical-lr", [0.0, 3.0, 0.0, 2.0], 1),
        ] {
            let dom = DomTree::parse(&format!(
                r#"<!doctype html><html style="direction:rtl; border-block-start:2px solid; border-block-end:3px solid #123456; writing-mode:{mode}">"#
            ));
            let mut fonts = FontRegistry::new();
            let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
            let styles = engine.compute_tree_with_viewport(&dom, 360.0, 640.0);
            let style = &styles[&dom.document_element().unwrap()];
            assert_eq!(style.border_width, expected);
            assert_eq!(style.border_colors()[end], [0x12, 0x34, 0x56, 255]);
        }
    }

    #[test]
    fn inset_and_outset_borders_shade_each_side() {
        let dom = DomTree::parse(
            r#"<!doctype html><body><iframe id="ua"></iframe><div id="tinted" style="border:2px inset #c1121f;color:#123456"></div><div id="out" style="border:3px outset;border-left-style:solid"></div><table id="t" style="border:2px inset"></table></body>"#,
        );
        let mut fonts = FontRegistry::new();
        let engine = load_document_styles(&dom, Path::new("."), None, &mut fonts).unwrap();
        let styles = engine.compute_tree_with_viewport(&dom, 360.0, 640.0);
        let by_id = |id: &str| {
            dom.nodes
                .iter()
                .find(|n| dom.attr(n.id, "id") == Some(id))
                .unwrap()
                .id
        };
        // UA 的 iframe 边框：currentColor 以 rgb(238, 238, 238) 为基色，上、左边取暗色。
        let ua = &styles[&by_id("ua")];
        assert_eq!(ua.border_width, [2.; 4]);
        let (dark, light) = ([154, 154, 154, 255], [238, 238, 238, 255]);
        assert_eq!(ua.border_colors(), [dark, light, light, dark]);
        let tinted = styles[&by_id("tinted")].border_colors();
        assert_eq!(tinted[1], tinted[2]);
        assert_ne!(tinted[0], tinted[1]);
        let out = styles[&by_id("out")].border_colors();
        assert_eq!(out, [light, dark, dark, [0, 0, 0, 255]]);
        // 合并边框模型不在这里改色。
        assert_eq!(
            styles[&by_id("t")].border_flat_colors(),
            [[0, 0, 0, 255]; 4]
        );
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
        let parent = ComputedStyle::root_default(16.0, LineHeight::Normal);
        let mut style = parent.clone();
        let set = |style: &mut ComputedStyle, val: &str| {
            emphasis_style::apply(style, &parent, "text-emphasis-position", val);
        };
        // (横排在 under 侧, 竖排在 left 侧)
        let pos = |style: &ComputedStyle| (style.emphasis_under, style.emphasis_left);
        assert_eq!(pos(&style), (false, false));

        set(&mut style, "under left");
        assert_eq!(pos(&style), (true, true));

        set(&mut style, "under");
        assert_eq!(pos(&style), (true, false));

        set(&mut style, "over left");
        assert_eq!(pos(&style), (false, true));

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
            set(&mut style, "under left");
            set(&mut style, invalid);
            assert_eq!(pos(&style), (true, true), "{invalid:?}");
        }
        set(&mut style, "LEFT OVER");
        assert_eq!(pos(&style), (false, true));
        set(&mut style, "initial");
        assert_eq!(pos(&style), (false, false));
    }

    #[test]
    fn emphasis_auto_shape_resolves_per_writing_mode_at_use_time() {
        let parent = ComputedStyle::root_default(16.0, LineHeight::Normal);
        let mut style = parent.clone();
        emphasis_style::apply(&mut style, &parent, "text-emphasis", "open");
        // Blink 158：横排排版模式下 auto 形状为 dot，竖排为 sesame。
        assert_eq!(style.emphasis_mark().as_deref(), Some("\u{25E6}"));
        let mut child = style.clone();
        child.writing_mode = WritingMode::VerticalRl;
        assert_eq!(child.emphasis_mark().as_deref(), Some("\u{FE46}"));
        emphasis_style::apply(&mut style, &parent, "text-emphasis-style", "'\u{203B}x'");
        assert_eq!(style.emphasis_mark().as_deref(), Some("\u{203B}"));
        assert!(!emphasis_style::can_receive_emphasis(' '));
        assert!(!emphasis_style::can_receive_emphasis('\u{200D}'));
        assert!(emphasis_style::can_receive_emphasis('\u{3002}'));
    }

    #[test]
    fn text_stroke_keywords_scale_with_the_font() {
        let parent = ComputedStyle::root_default(16.0, LineHeight::Normal);
        let mut style = parent.clone();
        let ctx = LengthContext {
            em: 48.,
            root_fs: 16.,
            viewport_w: 800.,
            viewport_h: 600.,
            percent_base: None,
        };
        decoration::apply(&mut style, &parent, "-webkit-text-stroke", "thick red", ctx);
        assert_eq!(
            style.decoration.stroke.resolve([0; 4]),
            Some((5., [255, 0, 0, 255]))
        );
        decoration::apply(&mut style, &parent, "-webkit-text-stroke-width", "10%", ctx);
        assert_eq!(
            style.decoration.stroke.resolve([0; 4]),
            Some((5., [255, 0, 0, 255]))
        );
        decoration::apply(&mut style, &parent, "-webkit-text-stroke", "initial", ctx);
        assert_eq!(style.decoration.stroke.resolve([0; 4]), None);
    }
}
