//! 文本切分（ICU4X）、双向重排（UAX #9）与 HarfBuzz 系整形（`rustybuzz`）。
//!
//! 严格对齐 `docs/architecture.md` 要求：
//! - 扩展字素簇切分使用 ICU4X `GraphemeClusterSegmenter`（UAX #29，根区域设置，与参考端 `'und'` 一致）；
//! - 断行使用 ICU4X `LineSegmenter::new_dictionary()`（UAX #14 + ICU 泰/老挝/高棉/缅甸词典数据）；
//! - 双向文本使用 `unicode-bidi`（UAX #9）；
//! - OpenType 整形使用 `rustybuzz`（纯 Rust HarfBuzz 实现）。

use std::collections::BTreeSet;
use std::str::FromStr;

use icu_segmenter::{
    GraphemeClusterSegmenter, LineBreakOptions, LineBreakStrictness, LineBreakWordOption,
    LineSegmenter,
};
use rustybuzz::ttf_parser::Tag;
use rustybuzz::{script, Direction as HbDirection, Feature, Language, Script, UnicodeBuffer};
use unicode_bidi::{BidiInfo, Level};
use unicode_ccc::{get_canonical_combining_class, CanonicalCombiningClass};

use crate::fonts::{FontRegistry, LoadedFont};
use crate::style::{Direction, LineBreak, TextTransform, WordBreak};
use crate::vertical_orientation::{vertical_orientation, VerticalOrientation};

/// 一个原始 DOM 文本节点切分出的单个扩展字素簇（对应 `fl_tree::Cluster`）。
#[derive(Debug, Clone)]
pub struct GraphemeSlice {
    /// UTF-16 起始偏移（与 DOM Range 一致）。
    pub utf16_offset: u32,
    /// UTF-8 起始字节偏移。
    pub byte_start: usize,
    /// 原始文本片段。
    pub text: String,
}

/// 用 ICU4X 按 UAX #29 将 DOM 文本节点切分为扩展字素簇并计算 UTF-16 偏移。
pub fn segment_graphemes(text: &str) -> Vec<GraphemeSlice> {
    let seg = GraphemeClusterSegmenter::new();
    let boundaries: Vec<usize> = seg.segment_str(text).collect();
    let mut out: Vec<GraphemeSlice> = Vec::with_capacity(boundaries.len().saturating_sub(1));
    let mut utf16_offset: u32 = 0;

    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        let slice = &text[start..end];
        out.push(GraphemeSlice {
            utf16_offset,
            byte_start: start,
            text: slice.to_owned(),
        });
        utf16_offset += slice.encode_utf16().count() as u32;
    }
    out
}

/// Unicode SpecialCasing 的 Before_Dot / After_I 共用同一个匹配点。
/// 从 I 向后找第一个组合类为 0 或 230 的字符，只有它是 U+0307 时才消去该点。
fn turkic_lowercase(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices();
    let mut dot = None;
    while let Some((i, ch)) = chars.next() {
        if dot == Some(i) {
            dot = None;
            continue;
        }
        match ch {
            'I' => {
                dot = chars
                    .clone()
                    .find(|&(_, c)| {
                        matches!(
                            get_canonical_combining_class(c),
                            CanonicalCombiningClass::NotReordered | CanonicalCombiningClass::Above
                        )
                    })
                    .and_then(|(pos, c)| (c == '\u{0307}').then_some(pos));
                out.push(if dot.is_some() { 'i' } else { 'ı' });
            }
            'İ' => out.push('i'),
            _ => out.extend(ch.to_lowercase()),
        }
    }
    out
}

/// 按 CSS `text-transform` 与语言转换单个字素簇，含土耳其语和阿塞拜疆语的 I 映射。
pub fn apply_text_transform(text: &str, transform: TextTransform, lang: Option<&str>) -> String {
    let is_turkic = lang.is_some_and(|tag| {
        let primary = tag.split('-').next().unwrap_or_default();
        primary.eq_ignore_ascii_case("tr") || primary.eq_ignore_ascii_case("az")
    });
    match transform {
        TextTransform::None => text.to_owned(),
        TextTransform::Uppercase => {
            if is_turkic {
                let mut out = String::with_capacity(text.len());
                for ch in text.chars() {
                    if ch == 'i' {
                        out.push('İ');
                    } else {
                        out.extend(ch.to_uppercase());
                    }
                }
                out
            } else {
                text.to_uppercase()
            }
        }
        TextTransform::Lowercase => {
            if is_turkic {
                turkic_lowercase(text)
            } else {
                text.to_lowercase()
            }
        }
        TextTransform::Capitalize => text.to_owned(),
    }
}

/// 在整段收集完成后，按词首规则处理 `text-transform: capitalize`。
pub fn capitalize_cluster(text: &str, prev_was_alnum: bool, lang: Option<&str>) -> String {
    if prev_was_alnum {
        return text.to_owned();
    }
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let head = apply_text_transform(&first.to_string(), TextTransform::Uppercase, lang);
    let mut out = head;
    out.push_str(chars.as_str());
    out
}

/// 使用 ICU4X（含 ICU 泰文词典数据）计算逻辑文本中所有允许断行的字节边界集合。
pub fn line_break_opportunities(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
) -> BTreeSet<usize> {
    let mut opts = LineBreakOptions::default();
    opts.strictness = match line_break {
        LineBreak::Loose => LineBreakStrictness::Loose,
        LineBreak::Normal => LineBreakStrictness::Normal,
        LineBreak::Strict => LineBreakStrictness::Strict,
        LineBreak::Auto => LineBreakStrictness::Normal,
    };
    opts.word_option = match word_break {
        WordBreak::Normal => LineBreakWordOption::Normal,
        WordBreak::KeepAll => LineBreakWordOption::KeepAll,
        WordBreak::BreakAll => LineBreakWordOption::BreakAll,
    };

    let segmenter = LineSegmenter::new_dictionary_with_options(opts);
    segmenter
        .segment_str(text)
        .filter(|&pos| pos > 0 && pos <= text.len())
        .collect()
}

/// 单个整形后的字形及其归属的字符字节偏移。
#[derive(Debug, Clone)]
pub struct ShapedGlyph {
    pub glyph_id: u16,
    /// 对应输入 `run_text` 里的 UTF-8 字节偏移（HarfBuzz cluster）。
    pub cluster_byte: usize,
    pub x_advance: f64,
    pub y_advance: f64,
    pub x_offset: f64,
    pub y_offset: f64,
}

impl ShapedGlyph {
    /// 取当前排版行进轴上的正向前进距离（水平取 `x_advance`，竖排取 `-y_advance`）。
    #[inline]
    pub fn inline_advance(&self, vertical: bool) -> f64 {
        if vertical {
            -self.y_advance
        } else {
            self.x_advance
        }
    }
}

/// 一次整形的结果（视觉顺序排列）。
#[derive(Debug, Clone)]
pub struct ShapedRun {
    pub font_family: String,
    pub total_advance: f64,
    pub glyphs: Vec<ShapedGlyph>,
}

/// `shape_run` 参数集合。
#[derive(Debug, Clone, Copy)]
pub struct ShapeOptions<'a> {
    pub font_size: f64,
    pub font_weight: u16,
    pub rtl: bool,
    pub vertical: bool,
    pub lang: Option<&'a str>,
    pub letter_spacing: f64,
    pub word_spacing: f64,
    pub han_kerning: bool,
    pub prev_char: Option<char>,
    pub next_char: Option<char>,
    pub extra_features: &'a [Feature],
}

/// CJK 标点挤压分类（对应 Blink `HanKerning::CharType` / CSS Text 4 `text-spacing-trim`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HanPunctType {
    Other,
    Open,
    Close,
    Dot,
    Colon,
}

fn classify_han_punct(ch: char, font: &LoadedFont) -> HanPunctType {
    let kind = match ch {
        '「' | '『' | '（' | '〔' | '［' | '｛' | '〈' | '《' | '【' | '〝' | '‘' | '“' => {
            HanPunctType::Open
        }
        '」' | '』' | '）' | '〕' | '］' | '｝' | '〉' | '》' | '】' | '〞' | '〟' | '’' | '”' => {
            HanPunctType::Close
        }
        '、' | '。' | '，' | '．' => HanPunctType::Dot,
        '：' | '；' => HanPunctType::Colon,
        _ => return HanPunctType::Other,
    };
    // 仅对字体中真正为全宽字形的标点启用 CJK 挤压（避免拉丁字体比例弯引号被误挤）。
    if font.is_fullwidth_char(ch) {
        kind
    } else {
        HanPunctType::Other
    }
}

fn is_close_dot_or_colon(t: HanPunctType) -> bool {
    matches!(
        t,
        HanPunctType::Close | HanPunctType::Dot | HanPunctType::Colon
    )
}

/// 为行内 CJK 标点计算 Blink `HanKerning`（CSS Text 4 `text-spacing-trim: normal`）对应的
/// OpenType `halt` / `vhal` 特性范围列表。
fn compute_han_kerning_features(
    text: &str,
    font: &LoadedFont,
    vertical: bool,
    prev_char: Option<char>,
    next_char: Option<char>,
) -> Vec<Feature> {
    let chars: Vec<(usize, usize, HanPunctType)> = text
        .char_indices()
        .map(|(s, ch)| (s, s + ch.len_utf8(), classify_han_punct(ch, font)))
        .collect();
    if chars.is_empty() {
        return Vec::new();
    }

    let tag = if vertical {
        Tag::from_bytes(b"vhal")
    } else {
        Tag::from_bytes(b"halt")
    };
    let prev_outer = prev_char.map_or(HanPunctType::Other, |c| classify_han_punct(c, font));
    let next_outer = next_char.map_or(HanPunctType::Other, |c| classify_han_punct(c, font));

    let mut features: Vec<Feature> = Vec::new();
    for (i, &(bs, be, cur)) in chars.iter().enumerate() {
        let prev_t = if i > 0 { chars[i - 1].2 } else { prev_outer };
        let next_t = if i + 1 < chars.len() {
            chars[i + 1].2
        } else {
            next_outer
        };
        let should_trim = match cur {
            HanPunctType::Open => prev_t != HanPunctType::Other,
            HanPunctType::Close | HanPunctType::Dot => is_close_dot_or_colon(next_t),
            HanPunctType::Colon | HanPunctType::Other => false,
        };
        if should_trim {
            features.push(Feature::new(tag, 1, bs..be));
        }
    }
    features
}

/// CSS Text 3 §8.1 词分隔符（`word-spacing` 作用对象）：U+0020、U+00A0、U+1361、
/// U+10100、U+10101、U+1039F、U+1091F。
pub fn is_word_separator(ch: char) -> bool {
    matches!(
        ch,
        '\u{0020}'
            | '\u{00A0}'
            | '\u{1361}'
            | '\u{10100}'
            | '\u{10101}'
            | '\u{1039F}'
            | '\u{1091F}'
    )
}

/// 对一段同字体、同方向的连续文本执行 `rustybuzz` HarfBuzz 整形。
pub fn shape_run(text: &str, font: &LoadedFont, opts: ShapeOptions<'_>) -> ShapedRun {
    let Some(face) = font.rustybuzz_face(opts.font_weight) else {
        return ShapedRun {
            font_family: font.family.clone(),
            total_advance: 0.0,
            glyphs: Vec::new(),
        };
    };

    let upem = f64::from(face.units_per_em()).max(1.0);
    let scale = opts.font_size / upem;

    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.set_direction(if opts.vertical {
        HbDirection::TopToBottom
    } else if opts.rtl {
        HbDirection::RightToLeft
    } else {
        HbDirection::LeftToRight
    });
    if let Some(lang) = opts.lang {
        if let Ok(hb_lang) = Language::from_str(lang) {
            buffer.set_language(hb_lang);
        }
        // 当分段仅含空格/标点（UAX #24 Common）时，结合文档语言设置默认脚本，
        // 对齐 Blink ScriptRunIterator 使字体 `locl`（如 NotoSansKR `hang/KOR ` 空格）生效。
        if text.chars().all(|c| !c.is_alphabetic()) {
            if let Some(sc) = default_script_for_lang(lang) {
                buffer.set_script(sc);
            }
        }
    }

    let mut features: Vec<Feature> = Vec::new();
    // CSS Text 3 §8.2：非零 letter-spacing 禁用可选连字（liga / clig）。
    if opts.letter_spacing.abs() > 1e-6 {
        features.push(Feature::new(Tag::from_bytes(b"liga"), 0, ..));
        features.push(Feature::new(Tag::from_bytes(b"clig"), 0, ..));
    }
    if opts.han_kerning {
        features.extend(compute_han_kerning_features(
            text,
            font,
            opts.vertical,
            opts.prev_char,
            opts.next_char,
        ));
    }
    features.extend_from_slice(opts.extra_features);

    let output = rustybuzz::shape(&face, &features, buffer);
    let infos = output.glyph_infos();
    let positions = output.glyph_positions();

    let mut glyphs: Vec<ShapedGlyph> = Vec::with_capacity(infos.len());
    let mut total_advance: f64 = 0.0;

    for (info, pos) in infos.iter().zip(positions.iter()) {
        let cluster_byte = info.cluster as usize;
        let mut x_adv = f64::from(pos.x_advance) * scale;
        let mut y_adv = f64::from(pos.y_advance) * scale;
        let x_off = f64::from(pos.x_offset) * scale;
        let y_off = f64::from(pos.y_offset) * scale;

        if opts.vertical {
            let mut v_adv = -y_adv;
            if v_adv > 0.0 {
                v_adv += opts.letter_spacing;
                if text[cluster_byte..]
                    .chars()
                    .next()
                    .is_some_and(is_word_separator)
                {
                    v_adv += opts.word_spacing;
                }
            }
            y_adv = -v_adv;
            total_advance += v_adv;
        } else {
            // 仅在有前进宽度的基字形上叠加字距 / 词距（避免附加组合符号被拉开）。
            if x_adv > 0.0 {
                x_adv += opts.letter_spacing;
                if text[cluster_byte..]
                    .chars()
                    .next()
                    .is_some_and(is_word_separator)
                {
                    x_adv += opts.word_spacing;
                }
            }
            total_advance += x_adv;
        }

        glyphs.push(ShapedGlyph {
            glyph_id: info.glyph_id as u16,
            cluster_byte,
            x_advance: x_adv,
            y_advance: y_adv,
            x_offset: x_off,
            y_offset: y_off,
        });
    }

    ShapedRun {
        font_family: font.family.clone(),
        total_advance,
        glyphs,
    }
}

fn default_script_for_lang(lang: &str) -> Option<Script> {
    let primary = lang.split(['-', '_']).next().unwrap_or("");
    match primary {
        "ko" => Some(script::HANGUL),
        "ja" => Some(script::HAN),
        "zh" => Some(script::HAN),
        "ar" | "fa" | "ur" => Some(script::ARABIC),
        "th" => Some(script::THAI),
        "ru" | "uk" | "bg" | "sr" => Some(script::CYRILLIC),
        _ => None,
    }
}

/// 按 UAX #50（CSS Writing Modes `text-orientation: mixed`）判断字符在竖排中是否直立显示。
///
/// 对齐 Blink `Character::IsUprightInMixedVertical`：`Vertical_Orientation` 不是 `R` 即直立
/// （`Tr` / `Tu` 的竖排变体由整形时的 `vert` 特性负责）。数据表见 [`crate::vertical_orientation`]。
pub fn is_vertical_upright(ch: char) -> bool {
    vertical_orientation(ch) != VerticalOrientation::Rotated
}

/// 判断字符是否属于在 CSS Ruby `space-around` 均分时允许展开间距的 CJK 字符
/// （汉字、假名、谚文及全角形式；不含 UAX #50 里其余直立符号）。
pub fn is_cjk_expansion_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x11FF
            | 0x2018..=0x201F
            | 0x2026
            | 0x2E80..=0x2FDF
            | 0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE1F
            | 0xFE30..=0xFE4F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x2FA1F
    )
}

/// 双向重排后的视觉段（从左到右顺序）。
#[derive(Debug, Clone)]
pub struct VisualBidiRun {
    pub byte_start: usize,
    pub byte_end: usize,
    pub rtl: bool,
}

/// 对单行逻辑文本运行 UAX #9 双向算法，返回从左到右排列的视觉段列表。
pub fn bidi_visual_runs(line_text: &str, base_direction: Direction) -> Vec<VisualBidiRun> {
    if line_text.is_empty() {
        return Vec::new();
    }
    let base_level = match base_direction {
        Direction::Ltr => Level::ltr(),
        Direction::Rtl => Level::rtl(),
    };
    let bidi = BidiInfo::new(line_text, Some(base_level));
    let Some(para) = bidi.paragraphs.first() else {
        return vec![VisualBidiRun {
            byte_start: 0,
            byte_end: line_text.len(),
            rtl: base_direction == Direction::Rtl,
        }];
    };
    let (levels, runs) = bidi.visual_runs(para, 0..line_text.len());
    runs.into_iter()
        .map(|range| {
            let rtl = levels
                .get(range.start)
                .map_or(base_direction == Direction::Rtl, Level::is_rtl);
            VisualBidiRun {
                byte_start: range.start,
                byte_end: range.end,
                rtl,
            }
        })
        .collect()
}

/// 按字符在 `font-family` 回退栈中挑出第一个包含字形的锁定字体。
pub fn pick_font_for_cluster<'a>(
    fonts: &'a FontRegistry,
    stack: &[String],
    cluster_text: &str,
) -> Option<&'a LoadedFont> {
    let base_ch = cluster_text
        .chars()
        .find(|&c| !c.is_control())
        .or_else(|| cluster_text.chars().next())?;
    fonts.resolve_for_char(stack, base_ch)
}

/// 按 Blink `LayoutUnit`（1/64 CSS px）量化坐标。
#[inline]
pub fn snap_layout_unit(px: f64) -> f64 {
    (px * 64.0).round() / 64.0
}

/// 按 Blink `LayoutUnit::FromFloatFloor` 向下量化至 1/64 CSS px（用于字素簇左边界）。
#[inline]
pub fn floor_layout_unit(px: f64) -> f64 {
    (px * 64.0).floor() / 64.0
}

/// 按 Blink `LayoutUnit::FromFloatCeil` 向上量化至 1/64 CSS px（用于字素簇右边界）。
#[inline]
pub fn ceil_layout_unit(px: f64) -> f64 {
    (px * 64.0).ceil() / 64.0
}
