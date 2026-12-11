//! CSS 样式解析、自定义属性（`var(--*)`）、`@font-face` 提取、选择器级联与计算值。
//!
//! 覆盖冒烟语料与查词弹窗核心子集，严格遵守 CSS 级联优先级：
//! UA 默认表 < 矩阵基准层（`@layer`） < 作者外部/内联样式表（按特异度与文档顺序） < 行内 `style` 属性。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::dom::{DomTree, NodeId, NodeKind};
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
    pub margin: [f64; 4],       // top, right, bottom, left
    pub padding: [f64; 4],      // top, right, bottom, left
    pub border_width: [f64; 4], // top, right, bottom, left
    pub border_color: [u8; 4],
    pub gap: f64,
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
            letter_spacing: 0.0,
            word_spacing: 0.0,
            color: [0, 0, 0, 255],
            background_color: [0, 0, 0, 0],
            text_underline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            height: LengthOrAuto::Auto,
            margin: [0.0; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_color: [0, 0, 0, 255],
            gap: 0.0,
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
            letter_spacing: parent.letter_spacing,
            word_spacing: parent.word_spacing,
            color: parent.color,
            background_color: [0, 0, 0, 0],
            text_underline: false,
            text_line_through: false,
            width: LengthOrAuto::Auto,
            height: LengthOrAuto::Auto,
            margin: [0.0; 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_color: parent.color,
            gap: 0.0,
            custom_props: parent.custom_props.clone(),
        }
    }
}

/// 样式来源层（从低到高）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Ua = 0,
    MatrixBase = 1,
    Author = 2,
}

#[derive(Debug, Clone)]
struct StyleRule {
    origin: Origin,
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
    unsupported: bool,
}

/// 已解析的样式表集合（含收集到的 `@font-face` 与规则列表）。
pub struct StyleEngine {
    rules: Vec<StyleRule>,
    next_order: usize,
}

/// 解析 `<link>` 与 `<style>`，加载 `@font-face` 锁定字体并返回样式引擎。
pub fn load_document_styles(
    dom: &DomTree,
    base_dir: &Path,
    base_font_size: f64,
    base_line_height: &str,
    fonts: &mut FontRegistry,
) -> Result<StyleEngine, String> {
    let mut engine = StyleEngine {
        rules: Vec::new(),
        next_order: 0,
    };

    // 1. UA 默认样式表（对齐 Chromium html.css 核心块/行内/外边距规则）。
    engine.parse_stylesheet(UA_STYLESHEET, Origin::Ua, base_dir, fonts)?;

    // 2. 矩阵基准层（低于作者样式，对齐 extract.mjs @layer __fl_matrix_base）。
    let matrix_css =
        format!("html {{ font-size: {base_font_size}px; line-height: {base_line_height}; }}");
    engine.parse_stylesheet(&matrix_css, Origin::MatrixBase, base_dir, fonts)?;

    // 3. 文档外链 <link rel="stylesheet">
    for href in dom.stylesheet_links() {
        let css_path = resolve_local_path(base_dir, &href);
        let css_text = fs::read_to_string(&css_path)
            .map_err(|e| format!("读不到样式表 {}：{e}", css_path.display()))?;
        let css_dir = css_path.parent().unwrap_or(base_dir);
        engine.parse_stylesheet(&css_text, Origin::Author, css_dir, fonts)?;
    }

    // 4. 文档内联 <style>
    for css_text in dom.inline_styles() {
        engine.parse_stylesheet(&css_text, Origin::Author, base_dir, fonts)?;
    }

    Ok(engine)
}

impl StyleEngine {
    fn parse_stylesheet(
        &mut self,
        css: &str,
        origin: Origin,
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
                    order,
                    selector: sel,
                    decls: decls.clone(),
                });
            }
        }
        Ok(())
    }

    /// 为整棵 DOM 树计算所有元素节点的 `ComputedStyle`。
    pub fn compute_tree(
        &self,
        dom: &DomTree,
        base_font_size: f64,
        base_line_height: &str,
    ) -> BTreeMap<NodeId, ComputedStyle> {
        let mut styles: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
        let default_lh =
            parse_line_height(base_line_height, base_font_size).unwrap_or(LineHeight::Normal);
        if let Some(root) = dom.document_element() {
            let root_style = ComputedStyle::root_default(base_font_size, default_lh);
            self.compute_node(dom, root, &root_style, base_font_size, &mut styles);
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

        type MatchedRule<'r> = (Origin, (u32, u32, u32), usize, &'r [(String, String)]);
        let mut matched: Vec<MatchedRule<'_>> = Vec::new();
        for rule in &self.rules {
            if matches_selector(dom, id, &rule.selector) {
                matched.push((
                    rule.origin,
                    rule.selector.specificity,
                    rule.order,
                    &rule.decls,
                ));
            }
        }
        matched.sort_by_key(|&(origin, spec, order, _)| (origin, spec, order));

        let inline_decls = dom
            .attr(id, "style")
            .map(parse_declarations)
            .unwrap_or_default();

        // 第一遍：收集自定义属性 `--*`（含继承与本节点声明）。
        for (_, _, _, decls) in &matched {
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
        for (_, _, _, decls) in &matched {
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
        for (_, _, _, decls) in &matched {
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
                let idx = match style.writing_mode {
                    WritingMode::HorizontalTb => 0,
                    WritingMode::VerticalRl => 1,
                    WritingMode::VerticalLr => 3,
                };
                style.margin[idx] = px;
            }
        }
        "margin-block-end" => {
            if let Some(px) = parse_length_px(val, em, root_fs) {
                let idx = match style.writing_mode {
                    WritingMode::HorizontalTb => 2,
                    WritingMode::VerticalRl => 3,
                    WritingMode::VerticalLr => 1,
                };
                style.margin[idx] = px;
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
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let side = match key {
                "border-top" => 0,
                "border-right" => 1,
                "border-bottom" => 2,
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
            if let Some(px) = parse_length_px(val, em, root_fs) {
                style.gap = px;
            }
        }
        _ => {}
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

fn resolve_vars(value: &str, custom_props: &BTreeMap<String, String>) -> String {
    let mut cur = value.to_owned();
    for _depth in 0..8 {
        let Some(pos) = cur.find("var(") else {
            break;
        };
        let after = &cur[pos + 4..];
        let Some(end) = after.find(')') else {
            break;
        };
        let inside = &after[..end];
        let (name, fallback) = match inside.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inside.trim(), None),
        };
        let replacement = custom_props
            .get(name)
            .map(String::as_str)
            .or(fallback)
            .unwrap_or("");
        cur = format!("{}{replacement}{}", &cur[..pos], &after[end + 1..]);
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
    true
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
