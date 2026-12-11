//! 文本切分（ICU4X）、双向重排（UAX #9）与 HarfBuzz 系整形（`rustybuzz`）。
//!
//! 严格对齐 `docs/architecture.md` 要求：
//! - 扩展字素簇切分使用 ICU4X `GraphemeClusterSegmenter`（UAX #29，根区域设置，与参考端 `'und'` 一致）；
//! - 断行使用 ICU4X `LineSegmenter::new_dictionary()`（UAX #14 + ICU 泰/老挝/高棉/缅甸词典数据）；
//! - 双向文本使用 `unicode-bidi`（UAX #9）；
//! - OpenType 整形使用 `rustybuzz`（纯 Rust HarfBuzz 实现）。

use std::collections::BTreeSet;
use std::str::FromStr;

use icu_properties::{maps, EastAsianWidth, GeneralCategory, LineBreak as UaxLb};
use icu_segmenter::{
    GraphemeClusterSegmenter, LineBreakOptions, LineBreakStrictness, LineBreakWordOption,
    LineSegmenter,
};
use rustybuzz::ttf_parser::Tag;
use rustybuzz::{script, Direction as HbDirection, Feature, Language, Script, UnicodeBuffer};
use unicode_bidi::{BidiInfo, Level};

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

/// 按 CSS `text-transform` 与语言（支持土耳其语 `tr` 的 `i → İ` / `I → ı`）转换单个字素簇文本。
pub fn apply_text_transform(text: &str, transform: TextTransform, lang: Option<&str>) -> String {
    let is_turkish = lang.is_some_and(|l| l == "tr" || l.starts_with("tr-"));
    match transform {
        TextTransform::None => text.to_owned(),
        TextTransform::Uppercase => {
            if is_turkish {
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
            if is_turkish {
                let mut out = String::with_capacity(text.len());
                for ch in text.chars() {
                    if ch == 'I' {
                        out.push('ı');
                    } else if ch == 'İ' {
                        out.push('i');
                    } else {
                        out.extend(ch.to_lowercase());
                    }
                }
                out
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

/// 生效的断行规则配置档（对应 ICU4C 5 套 RBBI 规则表与 CSS Text 3 `anywhere`）。
///
/// 依据 CSS Text Module Level 3 §5.3、BCP 47 `-u-lb-*` 扩展以及 Chromium（Blink + ICU4C
/// `brkitr`）实测映射：
/// - `Strict`：`line.txt`（UAX #14 Unicode 15.1+ 默认，`CJ` 解析为 `NS`）；
/// - `Normal`：`line_normal.txt`（UAX #14 Unicode 15.1+，`CJ` 解析为 `ID`）；
/// - `NormalCj`：`line_normal_cj.txt`（`Normal` + CJ normal 规则：`U+301C`/`U+30A0` 归入 `ID`，
///   `U+201C` 按非东亚宽 `OP`、`U+201D` 按 `CL`）；
/// - `Loose`：`line_loose.txt`（`Normal` + CSS Text 3 非 CJ loose 规则：迭代符归入 `ID`、`IN ÷ IN`）；
/// - `LooseCj`：`line_loose_cj.txt`（`NormalCj` + `Loose` + CJ loose 规则：居中标点、`ID ÷ {U+2010, U+2013}`、
///   东亚宽 `PO`/`PR`）；
/// - `Anywhere`：CSS Text 3 `line-break: anywhere`（任意扩展字素簇边界可断）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineBreakProfile {
    Strict,
    Normal,
    NormalCj,
    Loose,
    LooseCj,
    Anywhere,
}

/// 将 CSS `line-break` 与生效 `lang` 映射为断行规则配置档（对齐 Blink `LayoutLocale` + ICU4C）。
fn resolve_line_break_profile(line_break: LineBreak, lang: Option<&str>) -> LineBreakProfile {
    let primary = lang
        .and_then(|l| l.split(['-', '_']).next())
        .map(str::to_ascii_lowercase);
    let primary = primary.as_deref().unwrap_or("");
    let is_zh = primary == "zh";
    let is_ja = primary == "ja";
    let is_ko = primary == "ko";
    let is_cjk = is_zh || is_ja || is_ko;

    match line_break {
        LineBreak::Anywhere => LineBreakProfile::Anywhere,
        // 中文（简/繁）未声明或 auto 与 normal 同走 line_normal_cj；
        // 日/韩及其他语言未声明或 auto 走 line_normal（CJ→ID，引号走 UAX #14 LB19a）。
        LineBreak::Auto => {
            if is_zh {
                LineBreakProfile::NormalCj
            } else {
                LineBreakProfile::Normal
            }
        }
        LineBreak::Normal => {
            if is_cjk {
                LineBreakProfile::NormalCj
            } else {
                LineBreakProfile::Normal
            }
        }
        // 韩语无日文小假名严格禁则（ICU4C `ko` 仍走 `line_normal`）。
        LineBreak::Strict => {
            if is_ko {
                LineBreakProfile::Normal
            } else {
                LineBreakProfile::Strict
            }
        }
        LineBreak::Loose => {
            if is_cjk {
                LineBreakProfile::LooseCj
            } else {
                LineBreakProfile::Loose
            }
        }
    }
}

/// UAX #14 LB19a 的东亚宽字符判定：`East_Asian_Width ∈ {F, W, H}`（不含 `A` Ambiguous）。
#[inline]
fn is_east_asian_fwh(ea: EastAsianWidth) -> bool {
    matches!(
        ea,
        EastAsianWidth::Fullwidth | EastAsianWidth::Wide | EastAsianWidth::Halfwidth
    )
}

/// CSS Text 3 §5.3 loose 下前后缀（`PO` / `PR`）的东亚宽字符判定：`East_Asian_Width ∈ {A, F, W}`。
#[inline]
fn is_east_asian_afw(ea: EastAsianWidth) -> bool {
    matches!(
        ea,
        EastAsianWidth::Ambiguous | EastAsianWidth::Fullwidth | EastAsianWidth::Wide
    )
}

/// CSS Text 3 §5.3 normal/loose（CJ）：允许在其前断行的中日文波浪号/双连字符。
#[inline]
fn is_cj_normal_hyphen_like(ch: char) -> bool {
    matches!(ch, '\u{301C}' | '\u{30A0}')
}

/// CSS Text 3 §5.3 loose：允许在其前断行的迭代符。
#[inline]
fn is_loose_iteration_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{3005}' | '\u{303B}' | '\u{309D}' | '\u{309E}' | '\u{30FD}' | '\u{30FE}'
    )
}

/// CSS Text 3 §5.3 loose（CJ）：允许在其前断行的居中标点。
#[inline]
fn is_loose_cj_centered_punct(ch: char) -> bool {
    matches!(
        ch,
        '\u{30FB}' | '\u{FF1A}' | '\u{FF1B}' | '\u{FF65}' | '\u{203C}' | '\u{FF01}' | '\u{FF1F}'
    ) || ('\u{2047}'..='\u{2049}').contains(&ch)
}

/// CSS Text 3 §5.3 loose（CJ）：允许在 `ID` 后、其前断行的连字符。
#[inline]
fn is_loose_cj_hyphen(ch: char) -> bool {
    matches!(ch, '\u{2010}' | '\u{2013}')
}

/// CSS Text 3 §5.3 loose（CJ）：东亚宽后缀（`LB=PO` 且 `EA ∈ {A, F, W}`）。
#[inline]
fn is_loose_cj_po(raw_lb: UaxLb, ea: EastAsianWidth) -> bool {
    raw_lb == UaxLb::PostfixNumeric && is_east_asian_afw(ea)
}

/// CSS Text 3 §5.3 loose（CJ）：东亚宽前缀（`LB=PR` 且 `EA ∈ {A, F, W}`）。
#[inline]
fn is_loose_cj_pr(raw_lb: UaxLb, ea: EastAsianWidth) -> bool {
    raw_lb == UaxLb::PrefixNumeric && is_east_asian_afw(ea)
}

/// 按 UAX #14 LB9 折叠组合字符（`X (CM | ZWJ)*`）后的基础断行单元。
#[derive(Debug, Clone, Copy)]
struct LbUnit {
    byte_start: usize,
    base_char: char,
    raw_lb: UaxLb,
    eff_lb: UaxLb,
    gc: GeneralCategory,
    ea: EastAsianWidth,
    /// 该单元末尾是否为 `ZWJ`（用于 UAX #14 LB8a：`ZWJ ×`）。
    ends_with_zwj: bool,
}

impl LbUnit {
    #[inline]
    fn is_ea_fwh(self) -> bool {
        is_east_asian_fwh(self.ea)
    }

    /// UAX #14 Unicode 15.1+ `QU_Pi`（`LB=QU` 且 `GC=Pi`）。
    #[inline]
    fn is_qu_pi(self) -> bool {
        self.eff_lb == UaxLb::Quotation && self.gc == GeneralCategory::InitialPunctuation
    }

    /// UAX #14 Unicode 15.1+ `QU_Pf`（`LB=QU` 且 `GC=Pf`）。
    #[inline]
    fn is_qu_pf(self) -> bool {
        self.eff_lb == UaxLb::Quotation && self.gc == GeneralCategory::FinalPunctuation
    }
}

/// 按 UAX #14 LB1 与当前配置档（CSS Text 3 §5.3 / ICU4C CJ）计算字符的有效行断类。
fn compute_effective_lb(
    ch: char,
    raw_lb: UaxLb,
    gc: GeneralCategory,
    ea: EastAsianWidth,
    profile: LineBreakProfile,
) -> UaxLb {
    // UAX #14 LB1：将 AI / SG / XX / SA / CJ 解析为默认类。
    let mut lb = match raw_lb {
        UaxLb::Ambiguous | UaxLb::Surrogate | UaxLb::Unknown => UaxLb::Alphabetic,
        UaxLb::ComplexContext => {
            if matches!(
                gc,
                GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
            ) {
                UaxLb::CombiningMark
            } else {
                UaxLb::Alphabetic
            }
        }
        UaxLb::ConditionalJapaneseStarter => {
            if profile == LineBreakProfile::Strict {
                UaxLb::Nonstarter
            } else {
                UaxLb::Ideographic
            }
        }
        other => other,
    };

    // ICU4C `line_normal_cj.txt` / `line_loose_cj.txt` 与 CSS Text 3 §5.3 重分类。
    if matches!(
        profile,
        LineBreakProfile::NormalCj | LineBreakProfile::LooseCj
    ) {
        if is_cj_normal_hyphen_like(ch) {
            lb = UaxLb::Ideographic;
        } else if ch == '\u{201C}' {
            // ICU4C `line_normal_cj`：U+201C（“）归入 OP（因 EA=A ∉ {F,W,H}，仍遵循 LB30）。
            lb = UaxLb::OpenPunctuation;
        } else if ch == '\u{201D}' {
            // ICU4C `line_normal_cj`：U+201D（”）归入 CL（遵循 LB13/LB16，不触发 LB30）。
            lb = UaxLb::ClosePunctuation;
        }
    }

    if matches!(profile, LineBreakProfile::Loose | LineBreakProfile::LooseCj)
        && is_loose_iteration_mark(ch)
    {
        lb = UaxLb::Ideographic;
    }

    if profile == LineBreakProfile::LooseCj {
        if is_loose_cj_centered_punct(ch) {
            lb = UaxLb::Ideographic;
        } else if is_loose_cj_pr(raw_lb, ea) && ch != '\u{00B1}' {
            // ICU4C `line_loose_cj`：东亚宽前缀（除 ± 外）在 loose CJ 下按 ID 放开前后断行。
            lb = UaxLb::Ideographic;
        }
    }

    lb
}

/// 将字符串按 UAX #14 LB9/LB10 折叠为基础断行单元列表。
fn collect_lb_units(text: &str, profile: LineBreakProfile) -> Vec<LbUnit> {
    let lb_map = maps::line_break();
    let gc_map = maps::general_category();
    let ea_map = maps::east_asian_width();

    let mut units: Vec<LbUnit> = Vec::with_capacity(text.chars().count());
    for (byte_start, ch) in text.char_indices() {
        let raw_lb = lb_map.get(ch);
        let gc = gc_map.get(ch);
        let ea = ea_map.get(ch);
        let eff_lb = compute_effective_lb(ch, raw_lb, gc, ea, profile);
        let is_cm_or_zwj = matches!(eff_lb, UaxLb::CombiningMark | UaxLb::ZWJ);

        if is_cm_or_zwj {
            // UAX #14 LB9：将 (CM | ZWJ) 附着到前一个非 {BK, CR, LF, NL, SP, ZW} 基字符。
            if let Some(prev) = units.last_mut() {
                if !matches!(
                    prev.eff_lb,
                    UaxLb::MandatoryBreak
                        | UaxLb::CarriageReturn
                        | UaxLb::LineFeed
                        | UaxLb::NextLine
                        | UaxLb::Space
                        | UaxLb::ZWSpace
                ) {
                    prev.ends_with_zwj = eff_lb == UaxLb::ZWJ;
                    continue;
                }
            }
            // UAX #14 LB10：孤立的 CM / ZWJ 视作 AL（若为 ZWJ 仍保留 LB8a 标记）。
            units.push(LbUnit {
                byte_start,
                base_char: ch,
                raw_lb,
                eff_lb: UaxLb::Alphabetic,
                gc,
                ea,
                ends_with_zwj: eff_lb == UaxLb::ZWJ,
            });
            continue;
        }

        units.push(LbUnit {
            byte_start,
            base_char: ch,
            raw_lb,
            eff_lb,
            gc,
            ea,
            ends_with_zwj: false,
        });
    }
    units
}

/// 判断单元 `idx` 之前是否存在 `NU (SY | IS)*` 数字表达式前缀（UAX #14 LB25）。
fn preceded_by_numeric_expr(units: &[LbUnit], idx: usize) -> bool {
    let mut k = idx;
    while k > 0 {
        k -= 1;
        match units[k].eff_lb {
            UaxLb::BreakSymbols | UaxLb::InfixNumeric => continue,
            UaxLb::Numeric => return true,
            _ => return false,
        }
    }
    false
}

/// 判断边界 `i`（位于 `units[i - 1]` 与 `units[i]` 之间）是否属于需由规范修正层重算的边界。
fn boundary_needs_rule_override(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let left = units[i - 1];
    let right = units[i];

    // 强制换行、空格、零宽空格（LB4-LB8, LB18）保留 ICU4X 原有结果。
    if matches!(
        left.eff_lb,
        UaxLb::MandatoryBreak
            | UaxLb::CarriageReturn
            | UaxLb::LineFeed
            | UaxLb::NextLine
            | UaxLb::Space
            | UaxLb::ZWSpace
    ) {
        return false;
    }

    // 1. UAX #14 15.1+ LB19 / LB19a 及 ICU4C `line_normal_cj` 对 `“`/`”` 的重分类。
    if left.raw_lb == UaxLb::Quotation || right.raw_lb == UaxLb::Quotation {
        return true;
    }
    // 2. CSS Text 3 §5.3 normal/loose（CJ）：波浪号/双连字符（U+301C, U+30A0）。
    if matches!(
        profile,
        LineBreakProfile::NormalCj | LineBreakProfile::LooseCj
    ) && is_cj_normal_hyphen_like(right.base_char)
    {
        return true;
    }
    // 3. CSS Text 3 §5.3 loose：迭代符与 `IN ÷ IN`（不可分字符之间）。
    if matches!(profile, LineBreakProfile::Loose | LineBreakProfile::LooseCj)
        && (is_loose_iteration_mark(right.base_char)
            || (left.eff_lb == UaxLb::Inseparable && right.eff_lb == UaxLb::Inseparable))
    {
        return true;
    }
    // 4. CSS Text 3 §5.3 loose（CJ）：居中标点、ID 后连字符、东亚宽 PO/PR。
    if profile == LineBreakProfile::LooseCj
        && (is_loose_cj_centered_punct(right.base_char)
            || (left.eff_lb == UaxLb::Ideographic && is_loose_cj_hyphen(right.base_char))
            || is_loose_cj_po(right.raw_lb, right.ea)
            || is_loose_cj_pr(left.raw_lb, left.ea)
            || is_loose_cj_pr(right.raw_lb, right.ea))
    {
        return true;
    }
    // 5. CSS Text 3 §5.2 `word-break: break-all`：允许字母/数字间断行，同时遵守 LB13/LB19a/LB21/LB30。
    word_break == WordBreak::BreakAll
        && matches!(
            left.eff_lb,
            UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric
        )
}

/// 按 UAX #14（Unicode 15.1+，LB6–LB31）与 CSS Text 3 §5.3 规则求值边界 `i` 是否允许断行。
fn allow_break_at(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let left = units[i - 1];
    let right = units[i];

    // LB6: × (BK | CR | LF | NL)
    if matches!(
        right.eff_lb,
        UaxLb::MandatoryBreak | UaxLb::CarriageReturn | UaxLb::LineFeed | UaxLb::NextLine
    ) {
        return false;
    }
    // LB7: × (SP | ZW)
    if matches!(right.eff_lb, UaxLb::Space | UaxLb::ZWSpace) {
        return false;
    }
    // LB8a: ZWJ ×
    if left.ends_with_zwj {
        return false;
    }
    // LB11: × WJ, WJ ×
    if left.eff_lb == UaxLb::WordJoiner || right.eff_lb == UaxLb::WordJoiner {
        return false;
    }
    // LB12: GL ×
    if left.eff_lb == UaxLb::Glue {
        return false;
    }
    // LB12a: [^SP BA HY] × GL
    if right.eff_lb == UaxLb::Glue
        && !matches!(
            left.eff_lb,
            UaxLb::Space | UaxLb::BreakAfter | UaxLb::Hyphen
        )
    {
        return false;
    }
    // LB13: × (CL | CP | EX | IS | SY)
    if matches!(
        right.eff_lb,
        UaxLb::ClosePunctuation
            | UaxLb::CloseParenthesis
            | UaxLb::Exclamation
            | UaxLb::InfixNumeric
            | UaxLb::BreakSymbols
    ) {
        return false;
    }
    // LB14: OP ×（含 NormalCj/LooseCj 中重分类为 OP 的 U+201C）
    if left.eff_lb == UaxLb::OpenPunctuation {
        return false;
    }
    // LB16: (CL | CP) × NS
    if matches!(
        left.eff_lb,
        UaxLb::ClosePunctuation | UaxLb::CloseParenthesis
    ) && right.eff_lb == UaxLb::Nonstarter
    {
        return false;
    }
    // LB17: B2 × B2
    if left.eff_lb == UaxLb::BreakBoth && right.eff_lb == UaxLb::BreakBoth {
        return false;
    }
    // LB19 & LB19a（Unicode 15.1+）：
    //   LB19:  × [QU - \p{Pi}], [QU - \p{Pf}] ×
    //   LB19a: [^$EastAsian] × QU, × QU ([^$EastAsian] | eot),
    //          QU × [^$EastAsian], (sot | [^$EastAsian]) QU ×
    if right.eff_lb == UaxLb::Quotation
        && (!right.is_qu_pi()
            || !left.is_ea_fwh()
            || units.get(i + 1).is_none_or(|next| !next.is_ea_fwh()))
    {
        return false;
    }
    if left.eff_lb == UaxLb::Quotation
        && (!left.is_qu_pf() || !right.is_ea_fwh() || i < 2 || !units[i - 2].is_ea_fwh())
    {
        return false;
    }
    // LB21: × (BA | HY | NS), BB ×；CSS Text 3 §5.3 loose CJ 例外：ID ÷ {U+2010, U+2013}。
    let loose_cj_hyphen_break = profile == LineBreakProfile::LooseCj
        && left.eff_lb == UaxLb::Ideographic
        && is_loose_cj_hyphen(right.base_char);
    if !loose_cj_hyphen_break
        && matches!(
            right.eff_lb,
            UaxLb::BreakAfter | UaxLb::Hyphen | UaxLb::Nonstarter
        )
    {
        return false;
    }
    if left.eff_lb == UaxLb::BreakBefore {
        return false;
    }
    // LB21a: HL (HY | BA) × [^HL]
    if matches!(left.eff_lb, UaxLb::Hyphen | UaxLb::BreakAfter)
        && i >= 2
        && units[i - 2].eff_lb == UaxLb::HebrewLetter
        && right.eff_lb != UaxLb::HebrewLetter
    {
        return false;
    }
    // LB21b: SY × HL
    if left.eff_lb == UaxLb::BreakSymbols && right.eff_lb == UaxLb::HebrewLetter {
        return false;
    }
    // LB22: × IN；CSS Text 3 §5.3 loose 例外：IN ÷ IN（非 IN 后接 IN 仍禁止断行）。
    if right.eff_lb == UaxLb::Inseparable
        && !(matches!(profile, LineBreakProfile::Loose | LineBreakProfile::LooseCj)
            && left.eff_lb == UaxLb::Inseparable)
    {
        return false;
    }
    // LB23a: PR × (ID | EB | EM), (ID | EB | EM) × PO；CSS Text 3 §5.3 loose CJ 放开东亚宽 PO/PR。
    let allow_loose_po =
        profile == LineBreakProfile::LooseCj && is_loose_cj_po(right.raw_lb, right.ea);
    let allow_loose_pr =
        profile == LineBreakProfile::LooseCj && is_loose_cj_pr(left.raw_lb, left.ea);
    if left.eff_lb == UaxLb::PrefixNumeric
        && matches!(
            right.eff_lb,
            UaxLb::Ideographic | UaxLb::EBase | UaxLb::EModifier
        )
        && !allow_loose_pr
    {
        return false;
    }
    if matches!(
        left.eff_lb,
        UaxLb::Ideographic | UaxLb::EBase | UaxLb::EModifier
    ) && right.eff_lb == UaxLb::PostfixNumeric
        && !allow_loose_po
    {
        return false;
    }
    // LB24: (PR | PO) × (AL | HL), (AL | HL) × (PR | PO)
    if (matches!(left.eff_lb, UaxLb::PrefixNumeric | UaxLb::PostfixNumeric)
        && matches!(right.eff_lb, UaxLb::Alphabetic | UaxLb::HebrewLetter))
        || (matches!(left.eff_lb, UaxLb::Alphabetic | UaxLb::HebrewLetter)
            && matches!(right.eff_lb, UaxLb::PrefixNumeric | UaxLb::PostfixNumeric))
    {
        return false;
    }
    // LB25: 数字表达式（PR/PO 与 NU 粘连；LooseCj 下除 U+00B0 外东亚宽 PO 在数字后放开）。
    let allow_loose_po_after_nu = allow_loose_po && right.base_char != '\u{00B0}';
    if matches!(left.eff_lb, UaxLb::PrefixNumeric | UaxLb::PostfixNumeric)
        && (right.eff_lb == UaxLb::Numeric
            || (matches!(right.eff_lb, UaxLb::OpenPunctuation | UaxLb::Hyphen)
                && units.get(i + 1).is_some_and(|n| n.eff_lb == UaxLb::Numeric)))
    {
        return false;
    }
    if left.eff_lb == UaxLb::Numeric
        && matches!(right.eff_lb, UaxLb::PostfixNumeric | UaxLb::PrefixNumeric)
        && !allow_loose_po_after_nu
    {
        return false;
    }
    if matches!(
        left.eff_lb,
        UaxLb::ClosePunctuation | UaxLb::CloseParenthesis
    ) && matches!(right.eff_lb, UaxLb::PostfixNumeric | UaxLb::PrefixNumeric)
        && preceded_by_numeric_expr(units, i - 1)
        && !allow_loose_po_after_nu
    {
        return false;
    }
    // LB23 / LB28（仅在非 break-all 下禁止 AL/HL/NU 之间断行；例如非东亚宽 PR 旁的字母仍受 LB24 约束）。
    if word_break != WordBreak::BreakAll
        && matches!(
            left.eff_lb,
            UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric
        )
        && matches!(
            right.eff_lb,
            UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric
        )
    {
        return false;
    }
    // LB30: (AL | HL | NU) × [OP - $EastAsian], [CP - $EastAsian] × (AL | HL | NU)
    // LB31: 其余位置允许断行。
    let blocked_by_lb30_open = matches!(
        left.eff_lb,
        UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric
    ) && right.eff_lb == UaxLb::OpenPunctuation
        && !right.is_ea_fwh();
    let blocked_by_lb30_close = left.eff_lb == UaxLb::CloseParenthesis
        && !left.is_ea_fwh()
        && matches!(
            right.eff_lb,
            UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric
        );
    !(blocked_by_lb30_open || blocked_by_lb30_close)
}

/// 使用 ICU4X（含 ICU 东南亚词典数据）计算逻辑文本中所有允许断行的字节边界集合，
/// 并在断点层面按 UAX #14（Unicode 15.1+ LB19/LB19a）与 CSS Text 3 §5.3 / ICU4C CJ 规则修正。
pub fn line_break_opportunities(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
    lang: Option<&str>,
) -> BTreeSet<usize> {
    if text.is_empty() {
        return BTreeSet::new();
    }

    let profile = resolve_line_break_profile(line_break, lang);

    // CSS Text 3 §5.3 `line-break: anywhere`：任意扩展字素簇边界均可断行。
    if profile == LineBreakProfile::Anywhere {
        let seg = GraphemeClusterSegmenter::new();
        return seg
            .segment_str(text)
            .filter(|&pos| pos > 0 && pos <= text.len())
            .collect();
    }

    // 底盘使用 ICU4X 1.5：仅启用 Strict/Normal（保持 ja_zh = false 规避 1.5 对 OP/QU 短路与
    // loose IN 漏检左值的缺陷），BreakAll 由下方统一规则处理以避免 1.5 错误将 Strict 下的 CJ 转为 ID。
    let mut opts = LineBreakOptions::default();
    opts.strictness = if profile == LineBreakProfile::Strict {
        LineBreakStrictness::Strict
    } else {
        LineBreakStrictness::Normal
    };
    opts.word_option = if word_break == WordBreak::KeepAll {
        LineBreakWordOption::KeepAll
    } else {
        LineBreakWordOption::Normal
    };
    opts.ja_zh = false;

    let segmenter = LineSegmenter::new_dictionary_with_options(opts);
    let mut breaks: BTreeSet<usize> = segmenter
        .segment_str(text)
        .filter(|&pos| pos > 0 && pos <= text.len())
        .collect();

    let units = collect_lb_units(text, profile);
    for i in 1..units.len() {
        if !boundary_needs_rule_override(&units, i, profile, word_break) {
            continue;
        }
        let pos = units[i].byte_start;
        if allow_break_at(&units, i, profile, word_break) {
            breaks.insert(pos);
        } else {
            breaks.remove(&pos);
        }
    }

    breaks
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
