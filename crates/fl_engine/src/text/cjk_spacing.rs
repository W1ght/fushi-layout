//! 中日文排版间距的字符分类与判定，逐条对齐 Blink（CfT 158，分支 8127）：
//!
//! - `text-spacing-trim`：`platform/fonts/shaping/text_spacing_trim.h` 的四个判定函数，
//!   以及 `HanKerning` 的原始字符类别（`character_property_data_generator.cc::SetHanKerning`）；
//! - `text-autospace`：UTR #59 East Asian Spacing 分类（同文件 `SetEastAsianSpacing`）与
//!   `core/layout/inline/text_auto_space.cc` 的插入位置规则；
//! - `text-justify`：`platform/text/justification_opportunity.cc` 的 `JustificationContext`
//!   与 `shape_result_spacing.cc` 的均分规则。
//!
//! 本模块只做与排版状态无关的纯判定；整形结果的改写与行内布局的接线见
//! `cjk_spacing_layout.rs`。

use icu_properties::{
    maps, script, sets, EastAsianWidth, GeneralCategory, GeneralCategoryGroup, Script,
};

use crate::style::{TextJustify, TextSpacingTrim};

// ---------------------------------------------------------------------------
// text-spacing-trim
// ---------------------------------------------------------------------------

/// Blink `ShouldTrimAdjacent`：相邻全角标点互相挤压（`space-all` 以外都做）。
/// 同时决定是否默认开启字体的 `chws` / `vchw`（`font_features.cc`）。
#[inline]
pub(crate) fn should_trim_adjacent(value: TextSpacingTrim) -> bool {
    value != TextSpacingTrim::SpaceAll
}

/// Blink `ShouldTrimStartOfParagraph`：段首（块首或强制换行后）的开标点挤压，只有 `trim-start`。
#[inline]
pub(crate) fn should_trim_start_of_paragraph(value: TextSpacingTrim) -> bool {
    value == TextSpacingTrim::TrimStart
}

/// Blink `ShouldTrimStartOfWrappedLine`：自动折行后的行首开标点挤压，`space-first` 与 `trim-start`。
/// 注意 Blink 的 `normal` 不挤压折行行首。
#[inline]
pub(crate) fn should_trim_start_of_wrapped_line(value: TextSpacingTrim) -> bool {
    matches!(
        value,
        TextSpacingTrim::SpaceFirst | TextSpacingTrim::TrimStart
    )
}

/// Blink `ShouldTrimEnd`：放不下时允许行末闭标点挤压（`space-all` 以外都做）。
#[inline]
pub(crate) fn should_trim_end(value: TextSpacingTrim) -> bool {
    value != TextSpacingTrim::SpaceAll
}

/// Blink `HanKerningCharType`：与字体无关的原始类别。`Dot` / `Colon` / `Semicolon` /
/// 引号要再按字体字形边界（`HanKerning::FontData`）解析成最终类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HanKerningCharType {
    Other,
    Open,
    Close,
    Middle,
    OpenNarrow,
    CloseNarrow,
    Dot,
    Colon,
    Semicolon,
    OpenQuote,
    CloseQuote,
}

/// 按 Blink `SetHanKerning` 求原始类别（CSS Text 4 §Text Spacing Character Classes）：
/// 先逐个登记引号、句读、冒号、分号、居中标点，再按
/// `[[:blk=CJK_Symbols:][:ea=F:] & [:gc=Ps:]]` 等四条集合登记开闭括号。
pub(crate) fn han_kerning_char_type(ch: char) -> HanKerningCharType {
    match ch {
        '\u{2018}' | '\u{201C}' => HanKerningCharType::OpenQuote,
        '\u{2019}' | '\u{201D}' => HanKerningCharType::CloseQuote,
        '\u{3000}' | '\u{00B7}' | '\u{2027}' | '\u{30FB}' => HanKerningCharType::Middle,
        '\u{3001}' | '\u{3002}' | '\u{FF0C}' | '\u{FF0E}' => HanKerningCharType::Dot,
        '\u{FF1A}' => HanKerningCharType::Colon,
        '\u{FF1B}' => HanKerningCharType::Semicolon,
        _ => {
            let gc = maps::general_category().get(ch);
            // CJK Symbols and Punctuation 区块（U+3000..U+303F）或 East_Asian_Width=F。
            let wide = ('\u{3000}'..='\u{303F}').contains(&ch)
                || maps::east_asian_width().get(ch) == EastAsianWidth::Fullwidth;
            match gc {
                GeneralCategory::OpenPunctuation if wide => HanKerningCharType::Open,
                GeneralCategory::ClosePunctuation if wide => HanKerningCharType::Close,
                GeneralCategory::OpenPunctuation => HanKerningCharType::OpenNarrow,
                GeneralCategory::ClosePunctuation => HanKerningCharType::CloseNarrow,
                _ => HanKerningCharType::Other,
            }
        }
    }
}

/// Blink `unicode::MaybeHanKerningOpen`：可能在行首 / 段首被挤压的开标点（含开弯引号）。
#[inline]
pub(crate) fn maybe_han_kerning_open(ch: char) -> bool {
    matches!(
        han_kerning_char_type(ch),
        HanKerningCharType::Open | HanKerningCharType::OpenQuote
    )
}

/// Blink `unicode::MaybeHanKerningClose`：可能在行末被挤压的闭标点（含闭弯引号）。
#[inline]
pub(crate) fn maybe_han_kerning_close(ch: char) -> bool {
    matches!(
        han_kerning_char_type(ch),
        HanKerningCharType::Close | HanKerningCharType::CloseQuote
    )
}

// ---------------------------------------------------------------------------
// text-autospace（UTR #59）
// ---------------------------------------------------------------------------

/// UTR #59 East Asian Spacing 类别（Blink `EastAsianSpacingType`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EastAsianSpacing {
    Other,
    Narrow,
    Wide,
    Conditional,
}

/// UTR #59 §1.1 的表意文字脚本：Bopo、Hani、Hang、Hira、Kana、Kits、Nshu、Tang、Yiii。
const IDEOGRAPHIC_SCRIPTS: [Script; 9] = [
    Script::Bopomofo,
    Script::Han,
    Script::Hangul,
    Script::Hiragana,
    Script::Katakana,
    Script::KhitanSmallScript,
    Script::Nushu,
    Script::Tangut,
    Script::Yi,
];

/// 按 Blink `SetEastAsianSpacing`（UTR #59 数据规则）求字符类别。
pub(crate) fn east_asian_spacing_type(ch: char) -> EastAsianSpacing {
    let gc = maps::general_category().get(ch);
    if gc == GeneralCategory::Unassigned {
        return EastAsianSpacing::Other;
    }
    let eaw = maps::east_asian_width().get(ch);
    if is_east_asian_wide(ch, gc, eaw) {
        return EastAsianSpacing::Wide;
    }
    // §2.3 的 F / H / W 排除对 Conditional 与 Narrow 相同。
    let fhw = matches!(
        eaw,
        EastAsianWidth::Fullwidth | EastAsianWidth::Halfwidth | EastAsianWidth::Wide
    );
    // §2 Conditional：Po，排除 F/H/W 与八个固定码位。
    if gc == GeneralCategory::OtherPunctuation
        && !fhw
        && !matches!(
            ch,
            '\u{0022}'
                | '\u{0027}'
                | '\u{002A}'
                | '\u{002F}'
                | '\u{00B7}'
                | '\u{2020}'
                | '\u{2021}'
                | '\u{2026}'
        )
    {
        return EastAsianSpacing::Conditional;
    }
    // §3 Narrow：L、M、Nd，排除 F/H/W（已归入 Wide 的不再重复）。
    if (GeneralCategoryGroup::Letter.contains(gc)
        || GeneralCategoryGroup::Mark.contains(gc)
        || gc == GeneralCategory::DecimalNumber)
        && !fhw
    {
        return EastAsianSpacing::Narrow;
    }
    EastAsianSpacing::Other
}

/// UTR #59 §1（Wide）：脚本或（非 N / Na 的）脚本扩展属于表意文字脚本，再排除 H、P、No、
/// 除 Sk 外的 S；U+3013 GETA MARK 例外地计入。
fn is_east_asian_wide(ch: char, gc: GeneralCategory, eaw: EastAsianWidth) -> bool {
    if ch == '\u{3013}' {
        return true;
    }
    if eaw == EastAsianWidth::Halfwidth
        || GeneralCategoryGroup::Punctuation.contains(gc)
        || gc == GeneralCategory::OtherNumber
        || (GeneralCategoryGroup::Symbol.contains(gc) && gc != GeneralCategory::ModifierSymbol)
    {
        return false;
    }
    if IDEOGRAPHIC_SCRIPTS.contains(&maps::script().get(ch)) {
        return true;
    }
    if matches!(eaw, EastAsianWidth::Narrow | EastAsianWidth::Neutral) {
        return false;
    }
    let scx = script::script_with_extensions();
    IDEOGRAPHIC_SCRIPTS
        .iter()
        .any(|&sc| scx.has_script(ch as u32, sc))
}

/// Blink `LayoutLocale::IsMacrolanguageChinese`：语言主标签属于 IANA 登记的 `zh` 宏语言成员。
pub(crate) fn is_macrolanguage_chinese(lang: Option<&str>) -> bool {
    let Some(lang) = lang else {
        return false;
    };
    let primary = lang.split('-').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        primary.as_str(),
        "cdo"
            | "cjy"
            | "cmn"
            | "cnp"
            | "cpx"
            | "csp"
            | "czh"
            | "czo"
            | "gan"
            | "hak"
            | "hnm"
            | "hsn"
            | "luh"
            | "lzh"
            | "mnp"
            | "nan"
            | "sjc"
            | "wuu"
            | "yue"
            | "zh"
    )
}

/// UTR #59 Conditional 的解析：中文（宏语言）按 Narrow，其余按 Other。
#[inline]
fn resolve_conditional(ty: EastAsianSpacing, is_chinese: bool) -> EastAsianSpacing {
    match ty {
        EastAsianSpacing::Conditional if is_chinese => EastAsianSpacing::Narrow,
        EastAsianSpacing::Conditional => EastAsianSpacing::Other,
        other => other,
    }
}

#[inline]
fn is_gc_mark(ch: char) -> bool {
    GeneralCategoryGroup::Mark.contains(maps::general_category().get(ch))
}

/// 判断相邻字素间是否存在自动间距机会，组合标记不单独参与分类。
pub(crate) fn autospace_boundary(left: &str, right: &str, is_chinese: bool) -> bool {
    let Some(a) = left.chars().rev().find(|&c| !is_gc_mark(c)) else {
        return false;
    };
    let Some(b) = right.chars().find(|&c| !is_gc_mark(c)) else {
        return false;
    };
    let classify = |c: char| resolve_conditional(east_asian_spacing_type(c), is_chinese);
    use EastAsianSpacing::{Narrow, Wide};
    matches!((classify(a), classify(b)), (Wide, Narrow) | (Narrow, Wide))
}

/// 求一段同样式文本内需要插入 `text-autospace` 间距的位置（Blink `TextAutoSpace::Apply`）。
///
/// 返回 `text` 内的字节偏移 `o`（`0 < o <= text.len()`），表示把间距加在 `text[..o]` 最后一个
/// 字素的前进量上（跨项的最终归属由布局层按文本项游标调整）。`o == text.len()` 是本段与 `next` 之间的边界，
/// 调用方须确认 `next` 所在的项同样启用了 `text-autospace`。段首与前文的边界归前一段，这里
/// 不返回。组合标记（gc=M）跳过，不改变前一个字符的类别。
pub(crate) fn autospace_offsets(text: &str, next: Option<char>, is_chinese: bool) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    let mut last_type = EastAsianSpacing::Other;
    let mut is_last_wide = false;
    let tail = next.map(|ch| (text.len(), ch));
    for (offset, ch) in text.char_indices().chain(tail) {
        if is_gc_mark(ch) {
            continue;
        }
        let mut ty = east_asian_spacing_type(ch);
        let is_wide = ty == EastAsianSpacing::Wide;
        if is_wide || is_last_wide {
            ty = resolve_conditional(ty, is_chinese);
            let last = resolve_conditional(last_type, is_chinese);
            let needs_space = (is_last_wide && ty == EastAsianSpacing::Narrow)
                || (is_wide && last == EastAsianSpacing::Narrow);
            if needs_space && offset > 0 {
                out.push(offset);
            }
        }
        last_type = ty;
        is_last_wide = is_wide;
    }
    out
}

/// 间距属于右侧文本项时，移动簇的首个字形原点，同时增加前进量。
/// 后续字形会由光标自然平移，不能再次移动。
pub(crate) fn leading_autospace(
    run: &mut crate::text::ShapedRun,
    offset: usize,
    spacing: f64,
    vertical: bool,
) {
    if let Some(g) = run.glyphs.iter_mut().find(|g| g.cluster_byte == offset) {
        if vertical {
            g.y_offset -= spacing;
            g.y_advance -= spacing;
        } else {
            g.x_offset += spacing;
            g.x_advance += spacing;
        }
        g.unsafe_to_break = true;
        run.total_advance += spacing;
    }
}

/// 把 `autospace_offsets` 求得的间距加到整形结果上（Blink `ShapeResult::ApplyTextAutoSpacing`）：
/// 加在偏移之前最后一个字素簇的字形前进量上。`axis_vertical` 指字形按竖排轴整形
/// （直立字形，前进量在 `y_advance`，向下为负）。
pub(crate) fn apply_autospace(
    run: &mut crate::text::ShapedRun,
    offsets: &[usize],
    spacing: f64,
    axis_vertical: bool,
    rtl: bool,
) {
    if spacing <= 0.0 {
        return;
    }
    for &offset in offsets {
        let Some(cluster) = run
            .glyphs
            .iter()
            .map(|g| g.cluster_byte)
            .filter(|&c| c < offset)
            .max()
        else {
            continue;
        };
        // 同一簇有多个字形时加在逻辑上最后一个字形：LTR 取视觉最右，RTL 取视觉最左。
        let index = if rtl {
            run.glyphs.iter().position(|g| g.cluster_byte == cluster)
        } else {
            run.glyphs.iter().rposition(|g| g.cluster_byte == cluster)
        };
        let Some(index) = index else {
            continue;
        };
        let glyph = &mut run.glyphs[index];
        if axis_vertical {
            glyph.y_advance -= spacing;
        } else {
            glyph.x_advance += spacing;
        }
        run.total_advance += spacing;
        for g in &mut run.glyphs {
            if g.cluster_byte == offset {
                g.unsafe_to_break = true;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// text-justify（JustificationContext）
// ---------------------------------------------------------------------------

/// Blink `unicode::TreatAsSpace`：空格、制表符、换行与不换行空格。
#[inline]
pub(crate) fn treat_as_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\u{00A0}')
}

/// Blink `unicode::IsCursiveScript`。
fn is_cursive_script(ch: char) -> bool {
    matches!(
        maps::script().get(ch),
        Script::Arabic
            | Script::HanifiRohingya
            | Script::Mandaic
            | Script::Mongolian
            | Script::Nko
            | Script::PhagsPa
            | Script::Syriac
    )
}

/// Blink `kIsCjkIdeographOrSymbolArray`（`character_property_data.h`）。
const CJK_IDEOGRAPH_OR_SYMBOL_VALUES: &[u32] = &[
    0x2C7, 0x2CA, 0x2CB, 0x2D9, 0x2020, 0x2021, 0x2030, 0x203B, 0x203C, 0x2042, 0x2047, 0x2048,
    0x2049, 0x2051, 0x20DD, 0x20DE, 0x2100, 0x2103, 0x2105, 0x2109, 0x210A, 0x2113, 0x2116, 0x2121,
    0x212B, 0x213B, 0x2150, 0x2151, 0x2152, 0x217F, 0x2189, 0x2307, 0x2312, 0x23CE, 0x2423, 0x25A0,
    0x25A1, 0x25A2, 0x25AA, 0x25AB, 0x25B1, 0x25B2, 0x25B3, 0x25B6, 0x25B7, 0x25BC, 0x25BD, 0x25C0,
    0x25C1, 0x25C6, 0x25C7, 0x25C9, 0x25CB, 0x25CC, 0x25EF, 0x2605, 0x2606, 0x260E, 0x2616, 0x2617,
    0x26A0, 0x2713, 0x271A, 0x273F, 0x2740, 0x2756, 0x2763, 0x2B1A, 0xFE10, 0xFE11, 0xFE12, 0xFE19,
    0xFF1D, 0x1F100, 0x1F200, 0x1F237, 0x1F32C, 0x1F336, 0x1F37D, 0x1F43F, 0x1F54F, 0x1F93B,
    0x1F946,
];

/// Blink `kIsCjkIdeographOrSymbolRanges`（闭区间）。
const CJK_IDEOGRAPH_OR_SYMBOL_RANGES: &[(u32, u32)] = &[
    (0x2E80, 0x2FDF),
    (0x31C0, 0x31EF),
    (0x3400, 0x4DBF),
    (0x4E00, 0x9FFF),
    (0xF900, 0xFAFF),
    (0x20000, 0x2FFFF),
    (0x2156, 0x215A),
    (0x2160, 0x216B),
    (0x2170, 0x217B),
    (0x23BE, 0x23CC),
    (0x2460, 0x2492),
    (0x249C, 0x24FF),
    (0x25CE, 0x25D3),
    (0x25E2, 0x25E6),
    (0x2600, 0x2603),
    (0x2660, 0x266F),
    (0x2672, 0x267D),
    (0x2776, 0x277F),
    (0x2FF0, 0x302D),
    (0x3031, 0x312F),
    (0x3190, 0x31BF),
    (0x3200, 0x33FF),
    (0x4DC0, 0x4DFF),
    (0xF860, 0xF862),
    (0xFE30, 0xFE6F),
    (0xFF00, 0xFF0C),
    (0xFF0E, 0xFF1A),
    (0xFF1F, 0xFFEF),
    (0x16FE0, 0x16FFF),
    (0x17000, 0x187FF),
    (0x18800, 0x18AFF),
    (0x1B000, 0x1B0FF),
    (0x1B100, 0x1B12F),
    (0x1B170, 0x1B2FF),
    (0x1F110, 0x1F129),
    (0x1F130, 0x1F149),
    (0x1F150, 0x1F169),
    (0x1F170, 0x1F189),
    (0x1F202, 0x1F219),
    (0x1F21B, 0x1F22E),
    (0x1F230, 0x1F231),
    (0x1F23B, 0x1F24F),
    (0x1F252, 0x1F2FF),
    (0x1F321, 0x1F32A),
    (0x1F394, 0x1F39F),
    (0x1F3CD, 0x1F3CE),
    (0x1F3D4, 0x1F3DF),
    (0x1F3F1, 0x1F3F2),
    (0x1F3F5, 0x1F3F7),
    (0x1F4FD, 0x1F4FE),
    (0x1F53E, 0x1F54A),
    (0x1F568, 0x1F573),
    (0x1F576, 0x1F579),
    (0x1F57B, 0x1F58F),
    (0x1F591, 0x1F594),
    (0x1F597, 0x1F5A3),
    (0x1F5A5, 0x1F5E7),
    (0x1F5E9, 0x1F5FA),
    (0x1F650, 0x1F67F),
    (0x1F6C6, 0x1F6CB),
    (0x1F6CD, 0x1F6CF),
    (0x1F6D3, 0x1F6D4),
    (0x1F6D9, 0x1F6DB),
    (0x1F6E0, 0x1F6EA),
    (0x1F6ED, 0x1F6F3),
    (0x1F6FD, 0x1F6FF),
    (0x1F900, 0x1F90B),
    (0x1FAC9, 0x1FACC),
];

/// Blink `unicode::IsCjkIdeographOrSymbol`：数组与区间两张表，外加 `Emoji_Presentation` 字符。
///
/// Blink 另把 RGI ZWJ / 修饰序列里出现的 Extended_Pictographic 码位也计入；ICU4X 1.5 不提供
/// 序列集合，这里以 `Emoji_Modifier_Base` 近似这部分（两者在常用表情上重合）。
pub(crate) fn is_cjk_ideograph_or_symbol(ch: char) -> bool {
    let cp = ch as u32;
    if cp < 0x2C7 {
        return false;
    }
    CJK_IDEOGRAPH_OR_SYMBOL_VALUES.contains(&cp)
        || CJK_IDEOGRAPH_OR_SYMBOL_RANGES
            .iter()
            .any(|&(lo, hi)| (lo..=hi).contains(&cp))
        || sets::emoji_presentation().contains(ch)
        || sets::emoji_modifier_base().contains(ch)
}

/// 两端对齐机会的上一字符类型（Blink `JustificationContext::Type`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JustifyCharType {
    Normal,
    AtomicInline,
    Cursive,
}

/// Blink `JustificationContext`：按逻辑顺序逐字符求两端对齐的扩展机会。
#[derive(Debug, Clone, Copy)]
pub(crate) struct JustificationContext {
    previous_type: JustifyCharType,
    is_after_opportunity: bool,
}

impl JustificationContext {
    /// Blink `ExpansionSetup`：行首不允许前置扩展，等同于「刚经过一个后置机会」。
    pub(crate) fn line_start() -> Self {
        Self {
            previous_type: JustifyCharType::Normal,
            is_after_opportunity: true,
        }
    }

    /// 当前是否处于「刚有后置机会」的状态（决定行末那个后置机会是否要去掉）。
    pub(crate) fn is_after_opportunity(&self) -> bool {
        self.is_after_opportunity
    }

    /// Blink `CheckOpportunity16`：返回（字符前是否扩展，字符后是否扩展）。
    /// 原子行内盒传 U+FFFC，纵中横传 U+3042（Blink `kTextCombineItemMarker`）。
    pub(crate) fn check(&mut self, method: TextJustify, ch: char) -> (bool, bool) {
        if sets::default_ignorable_code_point().contains(ch) {
            return (false, false);
        }
        let ty = if ch == '\u{FFFC}' {
            JustifyCharType::AtomicInline
        } else if is_cursive_script(ch) {
            JustifyCharType::Cursive
        } else {
            JustifyCharType::Normal
        };
        let previous = self.previous_type;
        self.previous_type = ty;
        match method {
            TextJustify::None => {
                self.is_after_opportunity = false;
                (false, false)
            }
            TextJustify::InterCharacter => {
                if ty != JustifyCharType::Normal {
                    let before = !self.is_after_opportunity && previous != ty;
                    self.is_after_opportunity = false;
                    return (before, false);
                }
                let before = !self.is_after_opportunity;
                self.is_after_opportunity = true;
                (before, true)
            }
            TextJustify::InterWord => {
                if treat_as_space(ch) {
                    self.is_after_opportunity = true;
                    (false, true)
                } else {
                    self.is_after_opportunity = false;
                    (false, false)
                }
            }
            TextJustify::Auto => {
                if treat_as_space(ch) {
                    self.is_after_opportunity = true;
                    return (false, true);
                }
                // Blink 对 8 位（Latin-1）字符串直接返回；Latin-1 范围内不会有 CJK 表意 / 符号。
                if !is_cjk_ideograph_or_symbol(ch) {
                    self.is_after_opportunity = false;
                    return (false, false);
                }
                let before = !self.is_after_opportunity;
                self.is_after_opportunity = true;
                (before, true)
            }
        }
    }
}

/// 一个扩展机会：所属单元下标与位置（前 / 后）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JustifySlot {
    pub unit: usize,
    pub before: bool,
}

/// 按 Blink `ShapeResultSpacing` 把 `extra` 分给各机会：每处
/// `floor(extra / count)`（16.16 定点），最后一处领取余数。返回与 `slots` 同序的间距。
pub(crate) fn distribute_justification(extra: f64, count: usize) -> Vec<f64> {
    if count == 0 || extra <= 0.0 {
        return vec![0.0; count];
    }
    let per = (extra * 65536.0 / count as f64).floor() / 65536.0;
    let mut out = vec![per; count];
    out[count - 1] = extra - per * (count - 1) as f64;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn han_kerning_types() {
        assert_eq!(han_kerning_char_type('「'), HanKerningCharType::Open);
        assert_eq!(han_kerning_char_type('〖'), HanKerningCharType::Open);
        assert_eq!(han_kerning_char_type('）'), HanKerningCharType::Close);
        assert_eq!(han_kerning_char_type('('), HanKerningCharType::OpenNarrow);
        assert_eq!(han_kerning_char_type('｢'), HanKerningCharType::OpenNarrow);
        assert_eq!(han_kerning_char_type('。'), HanKerningCharType::Dot);
        assert_eq!(han_kerning_char_type('“'), HanKerningCharType::OpenQuote);
        assert!(maybe_han_kerning_open('“'));
        assert!(maybe_han_kerning_close('』'));
        assert!(!maybe_han_kerning_close('。'));
    }

    #[test]
    fn east_asian_spacing_classes() {
        assert_eq!(east_asian_spacing_type('漢'), EastAsianSpacing::Wide);
        assert_eq!(east_asian_spacing_type('か'), EastAsianSpacing::Wide);
        assert_eq!(east_asian_spacing_type('ー'), EastAsianSpacing::Wide);
        assert_eq!(east_asian_spacing_type('〓'), EastAsianSpacing::Wide);
        assert_eq!(east_asian_spacing_type('、'), EastAsianSpacing::Other);
        assert_eq!(east_asian_spacing_type('ｶ'), EastAsianSpacing::Other);
        assert_eq!(east_asian_spacing_type('A'), EastAsianSpacing::Narrow);
        assert_eq!(east_asian_spacing_type('7'), EastAsianSpacing::Narrow);
        assert_eq!(east_asian_spacing_type('Ａ'), EastAsianSpacing::Other);
        assert_eq!(east_asian_spacing_type('!'), EastAsianSpacing::Conditional);
        assert_eq!(east_asian_spacing_type('/'), EastAsianSpacing::Other);
        assert_eq!(east_asian_spacing_type(' '), EastAsianSpacing::Other);
    }

    #[test]
    fn autospace_positions() {
        // 「日本語abc日本」：語|a 与 c|日 两处。
        let text = "日本語abc日本";
        assert_eq!(autospace_offsets(text, None, false), vec![9, 12]);
        // 与段后字符的边界。
        assert_eq!(autospace_offsets("漢字", Some('A'), false), vec![6]);
        // 条件标点：中文按 Narrow。
        assert_eq!(autospace_offsets("漢!", None, true), vec![3]);
        assert!(autospace_offsets("漢!", None, false).is_empty());
        // 组合标记不打断判定。
        assert_eq!(autospace_offsets("e\u{301}漢", None, false), vec![3]);
    }

    #[test]
    fn justification_auto_cjk() {
        let mut ctx = JustificationContext::line_start();
        let ops: Vec<(bool, bool)> = "ab漢字 c"
            .chars()
            .map(|c| ctx.check(TextJustify::Auto, c))
            .collect();
        assert_eq!(
            ops,
            vec![
                (false, false),
                (false, false),
                (true, true),
                (false, true),
                (false, true),
                (false, false)
            ]
        );
        assert_eq!(distribute_justification(1.0, 3).len(), 3);
    }
}
