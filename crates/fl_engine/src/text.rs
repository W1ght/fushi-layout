//! 文本切分（ICU4X）、双向重排（UAX #9）与 HarfBuzz 系整形（`rustybuzz`）。
//!
//! 严格对齐 `docs/architecture.md` 要求：
//! - 扩展字素簇切分使用 ICU4X `GraphemeClusterSegmenter`（UAX #29，根区域设置，与参考端 `'und'` 一致）；
//! - 断行使用 ICU4X `LineSegmenter::new_dictionary()`（UAX #14 + ICU 泰/老挝/高棉/缅甸词典数据）；
//! - 双向文本使用 `unicode-bidi`（UAX #9）；
//! - OpenType 整形使用 `rustybuzz`（纯 Rust HarfBuzz 实现）。

use std::collections::BTreeSet;
use std::str::FromStr;

use icu_properties::{
    maps, EastAsianWidth, GeneralCategory, IndicSyllabicCategory, LineBreak as UaxLb,
};
use icu_segmenter::{
    GraphemeClusterSegmenter, LineBreakOptions, LineBreakStrictness, LineBreakWordOption,
    LineSegmenter,
};
use rustybuzz::ttf_parser::Tag;
use rustybuzz::{script, Direction as HbDirection, Feature, Language, Script, UnicodeBuffer};
use unicode_bidi::{BidiInfo, Level};
use unicode_ccc::{get_canonical_combining_class, CanonicalCombiningClass};

use crate::fonts::{FontRegistry, LoadedFont};
use crate::style::{Direction, LineBreak, TextTransform, WhiteSpace, WordBreak};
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

/// 生效的断行规则配置档（对应 ICU4C 5 套 RBBI 规则表与 CSS Text 3 `anywhere`）。
///
/// 依据 CSS Text Module Level 3 §5.3、BCP 47 `-u-lb-*` 扩展以及 Chromium（Blink + ICU4C
/// `brkitr`）实测映射：
/// - `Strict`：`line.txt`（UAX #14 Unicode 15.1+ 默认，`CJ` 解析为 `NS`）；
/// - `Normal`：`line_normal.txt`（UAX #14 Unicode 15.1+，`CJ` 解析为 `ID`）；
/// - `NormalCj`：`line_normal_cj.txt`（`Normal` + CSS Text 3 CJ normal `U+301C`/`U+30A0`→`ID`，
///   以及 ICU4C `line_normal_cj.txt` 对 `U+201C`→非东亚宽 `OP`、`U+201D`→`CL` 的重分类）；
/// - `Loose`：`line_loose.txt`（`Normal` + CSS Text 3 非 CJ loose 规则：迭代符→`ID`、`IN ÷ IN`）；
/// - `LooseCj`：`line_loose_cj.txt`（`NormalCj` + `Loose` + CSS Text 3 CJ loose 居中标点、
///   `ID ÷ {U+2010, U+2013}`，以及 ICU4C `line_loose_cj.txt` 东亚宽 `PO`/`PR` 规则）；
/// - `Anywhere`：CSS Text 3 §5.3 `line-break: anywhere`（任意扩展字素簇边界可断，
///   可折叠空白与强制换行符前除外以保留行尾空格悬挂/折叠）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineBreakProfile {
    Strict,
    Normal,
    NormalCj,
    Loose,
    LooseCj,
    Anywhere,
}

impl LineBreakProfile {
    /// 是否启用 CJ normal/loose 重分类（ICU4C `line_normal_cj.txt` / `line_loose_cj.txt`）。
    #[inline]
    fn is_cj(self) -> bool {
        matches!(self, Self::NormalCj | Self::LooseCj)
    }

    /// 是否处于 `line-break: loose`（含 CJ 与非 CJ）。
    #[inline]
    fn is_loose(self) -> bool {
        matches!(self, Self::Loose | Self::LooseCj)
    }

    /// 是否启用 CJ loose 规则（ICU4C `line_loose_cj.txt`）。
    #[inline]
    fn is_loose_cj(self) -> bool {
        self == Self::LooseCj
    }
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
        // Blink 中中文（zh_Hans / zh_Hant）在 auto 与 normal 下均走 line_normal_cj；
        // 日/韩及其他语言在 auto 下走 line_normal（CJ→ID，引号走 UAX #14 LB19a）。
        LineBreak::Auto => {
            if is_zh {
                LineBreakProfile::NormalCj
            } else {
                LineBreakProfile::Normal
            }
        }
        // Blink 中显式 normal 在 zh / ja / ko 下均映射到 line_normal_cj。
        LineBreak::Normal => {
            if is_cjk {
                LineBreakProfile::NormalCj
            } else {
                LineBreakProfile::Normal
            }
        }
        // Blink（LayoutLocale / LazyLineBreakIterator）对韩语（ko）的 line-break: strict
        // 不启用日文小假名严格禁则，仍映射到 line_normal（这是 Blink 的语言映射策略，而非 ICU4C 默认）。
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

/// ICU4C `line_loose_cj.txt` / CSS Text 3 §5.3 loose 下前后缀（`PO` / `PR`）的东亚宽判定：
/// `East_Asian_Width ∈ {A, F, W}`。
#[inline]
fn is_east_asian_afw(ea: EastAsianWidth) -> bool {
    matches!(
        ea,
        EastAsianWidth::Ambiguous | EastAsianWidth::Fullwidth | EastAsianWidth::Wide
    )
}

/// Unicode 通用类别是否为字母或数字（CSS Text 3 §5.2 `word-break: keep-all` 词内字符判定）。
#[inline]
fn is_letter_or_number(gc: GeneralCategory) -> bool {
    matches!(
        gc,
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
            | GeneralCategory::LetterNumber
            | GeneralCategory::OtherNumber
    )
}

/// 统一计算 CSS Text 3 §5.3 与 ICU4C CJ 规则对单字符行断类的无条件重分类。
///
/// 收拢 `compute_effective_lb`、`boundary_needs_rule_override` 与 `allow_break_at` 的共用判定，
/// 返回 `Some(新行断类)` 表示当前配置档对该字符进行了重分类：
/// - `NormalCj` / `LooseCj`：
///   - `U+301C`（〜）、`U+30A0`（゠）→ `ID`（CSS Text 3 §5.3 normal/loose CJ）；
///   - `U+201C`（“）→ `OP`、`U+201D`（”）→ `CL`（来自 ICU4C `line_normal_cj.txt`，适用于
///     `zh_Hans` / `zh_Hant` / `ja` 以及 Blink 在显式 `normal`/`loose` 下同样选用的 `ko`）；
/// - `Loose` / `LooseCj`：迭代符 `U+3005/303B/309D/309E/30FD/30FE` → `ID`（CSS Text 3 §5.3）；
/// - `LooseCj`：
///   - 居中标点 `U+30FB/FF1A/FF1B/FF65/203C/2047–2049/FF01/FF1F` → `ID`（CSS Text 3 §5.3）；
///   - 东亚宽前缀 `LB=PR ∧ EA∈{A,F,W}` 除 `±`（`U+00B1`）外 → `ID`（来自 ICU4C
///     `line_loose_cj.txt`，非 CSS Text 3 §5.3 原文）。
fn profile_override_lb(
    ch: char,
    raw_lb: UaxLb,
    ea: EastAsianWidth,
    profile: LineBreakProfile,
) -> Option<UaxLb> {
    if profile.is_cj() {
        match ch {
            '\u{301C}' | '\u{30A0}' => return Some(UaxLb::Ideographic),
            '\u{201C}' => return Some(UaxLb::OpenPunctuation),
            '\u{201D}' => return Some(UaxLb::ClosePunctuation),
            _ => {}
        }
    }
    if profile.is_loose()
        && matches!(
            ch,
            '\u{3005}' | '\u{303B}' | '\u{309D}' | '\u{309E}' | '\u{30FD}' | '\u{30FE}'
        )
    {
        return Some(UaxLb::Ideographic);
    }
    if profile.is_loose_cj() {
        if matches!(
            ch,
            '\u{30FB}' | '\u{FF1A}' | '\u{FF1B}' | '\u{FF65}' | '\u{203C}' | '\u{2047}'
                ..='\u{2049}' | '\u{FF01}' | '\u{FF1F}'
        ) {
            return Some(UaxLb::Ideographic);
        }
        if raw_lb == UaxLb::PrefixNumeric && is_east_asian_afw(ea) && ch != '\u{00B1}' {
            return Some(UaxLb::Ideographic);
        }
    }
    None
}

/// CSS Text 3 §5.3 loose：是否允许在 `ID` 后、连字符 `{U+2010, U+2013}` 前断行。
///
/// 在 `word-break: normal` / `keep-all` 下 Blink 走 ICU4C，仅 `line_loose_cj.txt`（`LooseCj`）
/// 放开 `ID ÷ {U+2010, U+2013}`；在 `word-break: break-all` 下 Blink 走自研迭代器，按 CSS Text 3
/// §5.3 对所有 `loose`（含非 CJ）放开该断点。
#[inline]
fn allows_loose_hyphen_break(
    left: LbUnit,
    right: LbUnit,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let enabled =
        profile.is_loose_cj() || (profile.is_loose() && word_break == WordBreak::BreakAll);
    enabled
        && left.eff_lb == UaxLb::Ideographic
        && matches!(right.base_char, '\u{2010}' | '\u{2013}')
}

/// CSS Text 3 §5.3 loose：是否允许在两个不可分字符之间断行（仅 `IN ÷ IN`，非 `IN` 后接 `IN` 仍禁断）。
#[inline]
fn allows_loose_inseparable_break(left: LbUnit, right: LbUnit, profile: LineBreakProfile) -> bool {
    profile.is_loose() && left.eff_lb == UaxLb::Inseparable && right.eff_lb == UaxLb::Inseparable
}

/// ICU4C `line_loose_cj.txt`：`LooseCj` 下东亚宽后缀 `LB=PO ∧ EA∈{A,F,W}` 是否允许在 `ID`/谚文前放开断行。
#[inline]
fn allows_loose_cj_po_break(right: LbUnit, profile: LineBreakProfile) -> bool {
    profile.is_loose_cj() && right.raw_lb == UaxLb::PostfixNumeric && is_east_asian_afw(right.ea)
}

/// ICU4C `line_loose_cj.txt`（非 CSS Text 3 原文）：`LooseCj` 下东亚宽 `PO` 除 `°`（`U+00B0`）外
/// 允许在数字（`NU`）后断行。
#[inline]
fn allows_loose_cj_po_after_nu(right: LbUnit, profile: LineBreakProfile) -> bool {
    allows_loose_cj_po_break(right, profile) && right.base_char != '\u{00B0}'
}

/// 按 UAX #14 LB9 折叠组合字符（`X (CM | ZWJ)*`）后的基础断行单元。
#[derive(Debug, Clone, Copy)]
struct LbUnit {
    byte_start: usize,
    base_char: char,
    raw_lb: UaxLb,
    /// 应用 LB1 与配置档重分类后、`word-break: break-all` 之前的行断类。
    base_lb: UaxLb,
    /// 最终生效行断类（在 `word-break: break-all` 下将 `AL/HL/NU` 与原始类 `SA` 映射为 `ID`）。
    eff_lb: UaxLb,
    gc: GeneralCategory,
    ea: EastAsianWidth,
    /// 该单元末尾是否为 `ZWJ`（用于 UAX #14 LB8a：`ZWJ ×`）。
    ends_with_zwj: bool,
    /// 是否命中 [`profile_override_lb`] 重分类。
    profile_reclassified: bool,
    /// 是否在 `word-break: break-all` 下由 `AL/HL/NU` 或原始类 `SA` 转为 `ID`。
    break_all_reclassified: bool,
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

/// 泰文断词使用 ICU4X 自带的 ICU 词典。单纯最长匹配可能吞掉下一个词的首字，
/// 因此仿照 ICU 的 ThaiBreakEngine，只有后续也能切出词才优先选择该候选。
fn thai_dictionary_breaks(text: &str, breaks: &mut BTreeSet<usize>) {
    use icu_collections::char16trie::{Char16Trie, TrieResult};
    use icu_provider::prelude::*;
    use icu_segmenter::provider::{Baked, DictionaryForWordLineExtendedV1Marker};

    fn thai_letter(c: char) -> bool {
        matches!(c, '\u{0e01}'..='\u{0e3a}'|'\u{0e40}'..='\u{0e4e}')
    }
    if !text.chars().any(thai_letter) {
        return;
    }
    let req = DataRequest {
        locale: &"th".parse().expect("泰文区域标识"),
        metadata: Default::default(),
    };
    let Ok(data) = DataProvider::<DictionaryForWordLineExtendedV1Marker>::load(&Baked, req)
        .and_then(|resp| resp.take_payload())
    else {
        return;
    };
    let trie = Char16Trie::new(data.get().trie_data.clone());

    // 仅在同一段泰文内搜索，保留与数字、标点、其他文字的原始边界。
    let mut start = 0;
    while let Some((offset, _)) = text[start..]
        .char_indices()
        .find(|&(_, ch)| thai_letter(ch))
    {
        let base = start + offset;
        let run = text[base..].split(|ch| !thai_letter(ch)).next().unwrap();
        start = base + run.len();
        let mut words = Vec::new();
        let mut offsets = Vec::new();
        for (pos, _) in run.char_indices() {
            offsets.push(base + pos);
            let mut candidates = Vec::new();
            let mut iter = trie.iter();
            for (i, c) in run[pos..].chars().enumerate() {
                match iter.next(c) {
                    TrieResult::NoMatch => break,
                    TrieResult::NoValue => {}
                    TrieResult::Intermediate(_) => candidates.push(i + 1),
                    TrieResult::FinalValue(_) => {
                        candidates.push(i + 1);
                        break;
                    }
                }
            }
            words.push(candidates);
        }
        let chars: Vec<char> = run.chars().collect();
        let n = words.len();
        if n < 2 {
            continue;
        }
        let mut at = 0;
        let mut desired = Vec::new();
        while at < n {
            let mut next = at;
            let mut rank = 0;
            for &len in words[at].iter().rev() {
                let end = at + len;
                let score = if end == n
                    || words[end]
                        .iter()
                        .any(|&step| end + step == n || !words[end + step].is_empty())
                {
                    3
                } else if !words[end].is_empty() {
                    2
                } else {
                    1
                };
                if score > rank {
                    next = end;
                    rank = score;
                }
                if rank == 3 {
                    break;
                }
            }
            // 无法识别的词段并入短词；遇到可作为下一个词起点的位置再恢复词典切分。
            if next - at < 3 && next < n && words[next].is_empty() {
                next += 1;
                while next < n && words[next].is_empty() {
                    next += 1;
                }
            }
            while next < n
                && matches!(
                    maps::general_category().get(chars[next]),
                    GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
                )
            {
                next += 1;
            }
            // 泰文缩写符、重复符应附着在前一个词后。
            if next < n && chars[next] == 'ฯ' && !matches!(chars[next - 1], 'ฯ' | 'ๆ') {
                next += 1;
            }
            if next < n && chars[next] == 'ๆ' && chars[next - 1] != 'ๆ' {
                next += 1;
            }
            if next < n {
                desired.push(offsets[next]);
            }
            at = next;
        }
        let old: Vec<_> = breaks.range(base + 1..base + run.len()).copied().collect();
        for b in old {
            breaks.remove(&b);
        }
        breaks.extend(desired);
    }
}
/// 按 UAX #14 LB1、当前配置档与 CSS Text 3 §5.2 `word-break: break-all` 计算字符的行断类。
///
/// 返回 `(base_lb, eff_lb, profile_reclassified, break_all_reclassified)`：
/// - `base_lb`：LB1 + [`profile_override_lb`] 后的类（`SA` 中 `Mn`/`Mc` 归为 `CM`，其余归为 `AL`）；
/// - `eff_lb`：`word-break: break-all` 时按 CSS Text 3 §5.2 将「解析为 `NU`、`AL` 或 `SA` 的字符」
///   视为 `ID`。规范这里点名的是 `SA` 类本身（LB1 之前的原始类），因此 `SA` 里的 `Mn`/`Mc`
///   组合标记同样转为 `ID`、不被 LB9 折叠；这与 Blink `kBreakAllLineBreakClassTable` 一致：
///   该表按 ICU 原始 `Line_Break` 取类，`SA` 行对 `SA` 列可断，只有原始类为 `CM` 的字符才
///   不更新左侧类（Chromium 实测 `word-break: break-all` 下 `ข|ี`、`ก|ั`、`ด|ี` 均可断）。
///   原始 `LB=CM` 的组合标记（如 U+0301、希伯来点）与 `ZWJ` 不受影响，仍由 LB9 折叠进基字符。
fn compute_effective_lb(
    ch: char,
    raw_lb: UaxLb,
    gc: GeneralCategory,
    ea: EastAsianWidth,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> (UaxLb, UaxLb, bool, bool) {
    // UAX #14 LB1：将 AI / SG / XX / SA / CJ 解析为默认类。
    let mut base_lb = match raw_lb {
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

    let profile_reclassified = if let Some(ov) = profile_override_lb(ch, raw_lb, ea, profile) {
        base_lb = ov;
        true
    } else {
        false
    };

    let break_all_reclassified = word_break == WordBreak::BreakAll
        && (raw_lb == UaxLb::ComplexContext
            || matches!(
                base_lb,
                UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric
            ));
    let eff_lb = if break_all_reclassified {
        UaxLb::Ideographic
    } else {
        base_lb
    };

    (
        base_lb,
        eff_lb,
        profile_reclassified,
        break_all_reclassified,
    )
}

/// 将字符串按 UAX #14 LB9/LB10 折叠为基础断行单元列表。
fn collect_lb_units(text: &str, profile: LineBreakProfile, word_break: WordBreak) -> Vec<LbUnit> {
    let lb_map = maps::line_break();
    let gc_map = maps::general_category();
    let ea_map = maps::east_asian_width();

    let mut units: Vec<LbUnit> = Vec::with_capacity(text.chars().count());
    for (byte_start, ch) in text.char_indices() {
        let raw_lb = lb_map.get(ch);
        let gc = gc_map.get(ch);
        let ea = ea_map.get(ch);
        let (base_lb, eff_lb, profile_reclassified, break_all_reclassified) =
            compute_effective_lb(ch, raw_lb, gc, ea, profile, word_break);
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
            // UAX #14 LB10：孤立的 CM / ZWJ 视作 AL（break-all 下进一步视为 ID；ZWJ 保留 LB8a）。
            let isolated_eff = if word_break == WordBreak::BreakAll {
                UaxLb::Ideographic
            } else {
                UaxLb::Alphabetic
            };
            units.push(LbUnit {
                byte_start,
                base_char: ch,
                raw_lb,
                base_lb: UaxLb::Alphabetic,
                eff_lb: isolated_eff,
                gc,
                ea,
                ends_with_zwj: eff_lb == UaxLb::ZWJ,
                profile_reclassified: false,
                break_all_reclassified: word_break == WordBreak::BreakAll,
            });
            continue;
        }

        units.push(LbUnit {
            byte_start,
            base_char: ch,
            raw_lb,
            base_lb,
            eff_lb,
            gc,
            ea,
            ends_with_zwj: false,
            profile_reclassified,
            break_all_reclassified,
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
///
/// 仅在以下五类边界接管 ICU4X 结果，其余边界（含强制换行、空格、东南亚词典词界、谚文组合、
/// 印度语系连字、区域指示符配对、表情修饰符等）直接沿用底盘 ICU4X：
/// 1. 涉及引号 `QU`（Unicode 15.1+ LB19/LB19a 及 ICU4C `line_normal_cj.txt` `“`/`”`）；
/// 2. 任一侧命中 [`profile_override_lb`] 重分类；
/// 3. 命中上下文相关的 `loose` 例外（`IN ÷ IN`、`ID ÷ {U+2010, U+2013}`、东亚宽 `PO`）；
/// 4. `word-break: break-all` 下任一侧由 `AL/HL/NU` 或原始类 `SA` 转为 `ID` 的边界；
/// 5. `HL (HY | BA)` 之后的边界：ICU4X 1.5 按 Unicode 15.1 的 LB21a `HL (HY | BA) ×` 一律不断，
///    Unicode 16.0 起右侧限定为 `[^HL]`（见 [`blocked_by_hyphens_and_inseparables`]）。
fn boundary_needs_rule_override(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let left = units[i - 1];
    let right = units[i];

    // 强制换行、空格、零宽空格（LB4–LB8, LB18）保留 ICU4X 原有结果。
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

    left.raw_lb == UaxLb::Quotation
        || right.raw_lb == UaxLb::Quotation
        || left.profile_reclassified
        || right.profile_reclassified
        || left.break_all_reclassified
        || right.break_all_reclassified
        || allows_loose_inseparable_break(left, right, profile)
        || allows_loose_hyphen_break(left, right, profile, word_break)
        || allows_loose_cj_po_break(right, profile)
        || follows_hebrew_hyphen(units, i)
}

/// 边界 `i` 是否位于 `HL (HY | BA)` 之后（UAX #14 LB21a 的作用位置）。
#[inline]
fn follows_hebrew_hyphen(units: &[LbUnit], i: usize) -> bool {
    i >= 2
        && matches!(units[i - 1].eff_lb, UaxLb::Hyphen | UaxLb::BreakAfter)
        && units[i - 2].eff_lb == UaxLb::HebrewLetter
}

/// UAX #14 LB6、LB7、LB8a、LB11、LB12、LB12a：强制换行/空格/ZWJ/WJ/GL 禁断。
fn blocked_by_mandatory_and_glue(left: LbUnit, right: LbUnit) -> bool {
    // LB6: × (BK | CR | LF | NL)
    if matches!(
        right.eff_lb,
        UaxLb::MandatoryBreak | UaxLb::CarriageReturn | UaxLb::LineFeed | UaxLb::NextLine
    ) {
        return true;
    }
    // LB7: × (SP | ZW)
    if matches!(right.eff_lb, UaxLb::Space | UaxLb::ZWSpace) {
        return true;
    }
    // LB8a: ZWJ ×
    if left.ends_with_zwj {
        return true;
    }
    // LB11: × WJ, WJ ×
    if left.eff_lb == UaxLb::WordJoiner || right.eff_lb == UaxLb::WordJoiner {
        return true;
    }
    // LB12: GL ×；LB12a: [^SP BA HY] × GL
    left.eff_lb == UaxLb::Glue
        || (right.eff_lb == UaxLb::Glue
            && !matches!(
                left.eff_lb,
                UaxLb::Space | UaxLb::BreakAfter | UaxLb::Hyphen
            ))
}

/// LB13：闭合标点、感叹号、数字分隔符及斜杠等符号。
fn is_lb13_punctuation(class: UaxLb) -> bool {
    matches!(
        class,
        UaxLb::ClosePunctuation
            | UaxLb::CloseParenthesis
            | UaxLb::Exclamation
            | UaxLb::InfixNumeric
            | UaxLb::BreakSymbols
    )
}

/// UAX #14 LB13、LB14、LB16、LB17：闭合标点、开括号、闭括号后非首字与双连破折号禁断。
fn blocked_by_punctuation_and_brackets(left: LbUnit, right: LbUnit) -> bool {
    if is_lb13_punctuation(right.eff_lb) {
        return true;
    }
    // LB14: OP ×（含 NormalCj/LooseCj 中由 ICU4C line_normal_cj.txt 重分类为 OP 的 U+201C）
    if left.eff_lb == UaxLb::OpenPunctuation {
        return true;
    }
    // LB16: (CL | CP) × NS
    if matches!(
        left.eff_lb,
        UaxLb::ClosePunctuation | UaxLb::CloseParenthesis
    ) && right.eff_lb == UaxLb::Nonstarter
    {
        return true;
    }
    // LB17: B2 × B2
    left.eff_lb == UaxLb::BreakBoth && right.eff_lb == UaxLb::BreakBoth
}

/// UAX #14 Unicode 15.1+ LB19 与 LB19a 引号禁断规则：
/// - LB19：`× [QU - \p{Pi}]`，`[QU - \p{Pf}] ×`
/// - LB19a：`[^$EastAsian] × QU`，`× QU ([^$EastAsian] | eot)`，
///   `QU × [^$EastAsian]`，`(sot | [^$EastAsian]) QU ×`
fn blocked_by_quotations(units: &[LbUnit], i: usize) -> bool {
    let left = units[i - 1];
    let right = units[i];
    if right.eff_lb == UaxLb::Quotation
        && (!right.is_qu_pi()
            || !left.is_ea_fwh()
            || units.get(i + 1).is_none_or(|next| !next.is_ea_fwh()))
    {
        return true;
    }
    left.eff_lb == UaxLb::Quotation
        && (!left.is_qu_pf() || !right.is_ea_fwh() || i < 2 || !units[i - 2].is_ea_fwh())
}

/// UAX #14 LB21、LB21a、LB21b、LB22 及 CSS Text 3 §5.3 loose 例外（`ID ÷ {‐,–}`、`IN ÷ IN`）。
fn blocked_by_hyphens_and_inseparables(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let left = units[i - 1];
    let right = units[i];

    // LB21: × (BA | HY | NS), BB ×；loose 例外：ID ÷ {U+2010, U+2013}。
    // Blink 的 break-all 允许在字母或数字后的 HY 前换行；普通 CJK 表意字仍受 LB21 限制。
    let before_hyphen = word_break == WordBreak::BreakAll
        && right.raw_lb == UaxLb::Hyphen
        && matches!(
            left.base_lb,
            UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric
        );
    if !before_hyphen
        && !allows_loose_hyphen_break(left, right, profile, word_break)
        && matches!(
            right.eff_lb,
            UaxLb::BreakAfter | UaxLb::Hyphen | UaxLb::Nonstarter
        )
    {
        return true;
    }
    if left.eff_lb == UaxLb::BreakBefore {
        return true;
    }
    // LB21a（UAX #14 修订版 53 / Unicode 16.0）：HL (HY | [BA - $EastAsian]) × [^HL]，
    // `$EastAsian` 即 `ea ∈ {F, W, H}`。
    // Chromium 实测 `שלום-עולם` 在 normal / keep-all 下断成 `שלום-|עולם`（HY 后接 HL 可断），
    // break-all 下定宽复测同样可断；`width: 0` 时不断是行首上下文造成的排版层差异
    // （见 crates/fl_engine/scripts/line_break_probe.mjs 的定宽复测）。
    // break-all 下 HL 已按 CSS Text 3 §5.2 转为 ID，本规则不再适用（Blink break-all 表亦然）。
    if follows_hebrew_hyphen(units, i)
        && !(left.eff_lb == UaxLb::BreakAfter && left.is_ea_fwh())
        && right.eff_lb != UaxLb::HebrewLetter
    {
        return true;
    }
    // LB21b: SY × HL
    if left.eff_lb == UaxLb::BreakSymbols && right.eff_lb == UaxLb::HebrewLetter {
        return true;
    }
    // LB22: × IN；CSS Text 3 §5.3 loose 例外：IN ÷ IN。
    right.eff_lb == UaxLb::Inseparable && !allows_loose_inseparable_break(left, right, profile)
}

/// 判断行断类是否属于表意/表情/谚文音节（用于 LB23a 与 LB27）。
#[inline]
fn is_ideographic_or_hangul(lb: UaxLb) -> bool {
    matches!(
        lb,
        UaxLb::Ideographic
            | UaxLb::EBase
            | UaxLb::EModifier
            | UaxLb::H2
            | UaxLb::H3
            | UaxLb::JL
            | UaxLb::JV
            | UaxLb::JT
    )
}

/// UAX #14 LB23、LB23a、LB24、LB25、LB27、LB28、LB29：数字表达式、前后缀及字母/数字粘连。
fn blocked_by_numeric_and_alphanumeric(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
) -> bool {
    let left = units[i - 1];
    let right = units[i];

    // LB23a / LB27: PR × (ID | EB | EM | Hangul), (ID | EB | EM | Hangul) × PO
    // 注：LooseCj 下除 ± 外东亚宽 PR 已在 profile_override_lb 中重分类为 ID，不再触发 PR ×；
    // break-all 下数字 NU 映射为 ID 时，仍按原始类区分 ICU4C line_loose_cj.txt 对 `NU × °` 的禁断。
    if left.eff_lb == UaxLb::PrefixNumeric && is_ideographic_or_hangul(right.eff_lb) {
        return true;
    }
    let allow_loose_po = if left.base_lb == UaxLb::Numeric {
        allows_loose_cj_po_after_nu(right, profile)
    } else {
        allows_loose_cj_po_break(right, profile)
    };
    if is_ideographic_or_hangul(left.eff_lb)
        && right.eff_lb == UaxLb::PostfixNumeric
        && !allow_loose_po
    {
        return true;
    }
    // LB24: (PR | PO) × (AL | HL), (AL | HL) × (PR | PO)
    let is_pr_po = |lb| matches!(lb, UaxLb::PrefixNumeric | UaxLb::PostfixNumeric);
    let is_al_hl = |lb| matches!(lb, UaxLb::Alphabetic | UaxLb::HebrewLetter);
    if (is_pr_po(left.eff_lb) && is_al_hl(right.eff_lb))
        || (is_al_hl(left.eff_lb) && is_pr_po(right.eff_lb))
    {
        return true;
    }
    // LB25: 数字表达式（PR/PO 与 NU 粘连；LooseCj 下 ICU4C line_loose_cj.txt 放开除 ° 外东亚宽 PO）。
    let loose_po_after_nu = allows_loose_cj_po_after_nu(right, profile);
    if is_pr_po(left.eff_lb)
        && (right.eff_lb == UaxLb::Numeric
            || (matches!(right.eff_lb, UaxLb::OpenPunctuation | UaxLb::Hyphen)
                && units.get(i + 1).is_some_and(|n| n.eff_lb == UaxLb::Numeric)))
    {
        return true;
    }
    if left.eff_lb == UaxLb::Numeric && is_pr_po(right.eff_lb) && !loose_po_after_nu {
        return true;
    }
    if matches!(
        left.eff_lb,
        UaxLb::ClosePunctuation | UaxLb::CloseParenthesis
    ) && is_pr_po(right.eff_lb)
        && preceded_by_numeric_expr(units, i - 1)
        && !loose_po_after_nu
    {
        return true;
    }
    if matches!(left.eff_lb, UaxLb::BreakSymbols | UaxLb::InfixNumeric)
        && right.eff_lb == UaxLb::Numeric
        && preceded_by_numeric_expr(units, i)
    {
        return true;
    }
    // LB23 / LB28: (AL | HL | NU) × (AL | HL | NU)
    // 注：word-break: break-all 下 AL/HL/NU 已映射为 ID，此处自然放行词内断行。
    let is_al_hl_nu = |lb| matches!(lb, UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric);
    if is_al_hl_nu(left.eff_lb) && is_al_hl_nu(right.eff_lb) {
        return true;
    }
    // LB29: IS × (AL | HL)
    left.eff_lb == UaxLb::InfixNumeric && is_al_hl(right.eff_lb)
}

/// UAX #14 LB30：非东亚括号与相邻字母或数字之间禁断。
fn blocked_by_lb30(left: LbUnit, right: LbUnit) -> bool {
    let is_al_hl_nu = |lb| matches!(lb, UaxLb::Alphabetic | UaxLb::HebrewLetter | UaxLb::Numeric);
    // LB30: (AL | HL | NU) × [OP - $EastAsian], [CP - $EastAsian] × (AL | HL | NU)
    // 注：对于原始类为 QU（如 ICU4C line_normal_cj.txt 转为 OP 的 U+201C），Blink 在 break-all
    // 下仍回退给 ICU4C，因此使用 break-all 之前的 `left.base_lb`；普通括号（如 `(` / `)`）则使用
    // 已按 CSS Text 3 §5.2 转为 ID 的 `eff_lb`，故 `a|(`、`) |c` 放开断行。
    let lb30_left = if right.raw_lb == UaxLb::Quotation {
        left.base_lb
    } else {
        left.eff_lb
    };
    let blocked_by_lb30_open =
        is_al_hl_nu(lb30_left) && right.eff_lb == UaxLb::OpenPunctuation && !right.is_ea_fwh();
    let blocked_by_lb30_close =
        left.eff_lb == UaxLb::CloseParenthesis && !left.is_ea_fwh() && is_al_hl_nu(right.eff_lb);
    blocked_by_lb30_open || blocked_by_lb30_close
}

/// 对 [`boundary_needs_rule_override`] 选中的边界求值是否允许断行（UAX #14 + CSS Text 3 §5.2/§5.3）。
///
/// 本函数如实实现以下 UAX #14（Unicode 15.1+）规则（LB9/LB10 已在 [`collect_lb_units`] 折叠完成）：
/// - LB6、LB7、LB8a、LB11、LB12/12a（[`blocked_by_mandatory_and_glue`]）；
/// - LB13、LB14、LB16、LB17（[`blocked_by_punctuation_and_brackets`]）；
/// - LB19、LB19a（[`blocked_by_quotations`]）；
/// - LB21、LB21a、LB21b、LB22（[`blocked_by_hyphens_and_inseparables`]）；
/// - LB23、LB23a、LB24、LB25、LB27、LB28、LB29（[`blocked_by_numeric_and_alphanumeric`]）；
/// - LB30（[`blocked_by_lb30`]）与 LB31 默认放行。
///
/// 其余规则无需在此重复实现，原因如下：
/// - LB4、LB5、LB8、LB15a–d（空格相邻引号）与 LB18：以 `BK/CR/LF/NL/SP/ZW` 为左侧的边界直接沿用底盘
///   ICU4X 结果；
/// - LB20（`÷ CB` / `CB ÷`）：上方禁断规则均不匹配 `CB`，自然落到 LB31 放行；
/// - 行首连字符在排版时根据实际起点判断；LB26（谚文字母组合）、LB28a（印度语系连字）、LB30a（区域指示符配对）、
///   LB30b（表情修饰符）：涉及的边界不命中 `boundary_needs_rule_override`，由底盘 ICU4X 原样保留。
fn allow_break_at(
    units: &[LbUnit],
    i: usize,
    profile: LineBreakProfile,
    word_break: WordBreak,
) -> bool {
    let left = units[i - 1];
    let right = units[i];
    !(blocked_by_mandatory_and_glue(left, right)
        || blocked_by_punctuation_and_brackets(left, right)
        || blocked_by_quotations(units, i)
        || blocked_by_hyphens_and_inseparables(units, i, profile, word_break)
        || blocked_by_numeric_and_alphanumeric(units, i, profile)
        || blocked_by_lb30(left, right))
}

/// 判断字符是否属于 UAX #14 LB4/LB5/LB6 强制换行类（`BK | CR | LF | NL`）。
#[inline]
fn is_uax14_mandatory_break(lb: UaxLb) -> bool {
    matches!(
        lb,
        UaxLb::MandatoryBreak | UaxLb::CarriageReturn | UaxLb::LineFeed | UaxLb::NextLine
    )
}

/// CSS Text 3 §4.1 的「空白」（document white space）中会进入行内的两种：
/// U+0020（UAX #14 唯一的 `SP` 类字符）与 U+0009 TAB（`LB=BA`）。分段符由
/// [`is_uax14_mandatory_break`] 的 `BK/CR/LF/NL` 处理。
#[inline]
fn is_css_white_space(ch: char, lb: UaxLb) -> bool {
    lb == UaxLb::Space || ch == '\t'
}

/// CSS Text 3 §4.1.3 第 4 步行尾悬挂的「其他空格分隔符」在 Chromium 中的实际范围。
///
/// 规范把 `Zs` 中除空白外的空格分隔符都算在内，但 Blink `IsOtherSpaceSeparator` 只认
/// U+3000 IDEOGRAPHIC SPACE；实测 U+2002、U+2009、U+205F、U+1680、U+2007、U+202F 在
/// `line-break: anywhere` 下都不悬挂、其前可断，这里按参考端取 U+3000。
const IDEOGRAPHIC_SPACE: char = '\u{3000}';

/// CSS Text 3 §5.3 `line-break: anywhere`：任意扩展字素簇边界都是软换行机会，
/// 但在行尾会悬挂 / 移除的字符前不断（断在它们前面等于把它们挤到下一行行首，与悬挂矛盾）。
///
/// 依据 UAX #14 LB4–LB6 与 CSS Text 3 §4.1.3（Phase II），按 `white-space` 区分（均经 Chromium
/// `width: 0` 实测，`white-space` 取 normal / pre-line / pre-wrap / break-spaces）：
/// - `BK/CR/LF/NL` 之后必断（LB4/LB5），之前不断（LB6）；
/// - `break-spaces`：保留的空白不悬挂（§4.1.3 第 4 步例外），其余边界都可断；
/// - `pre-wrap`：保留的空白与 U+3000 无条件悬挂，其前不断；
/// - `normal` / `pre-line`：可折叠空白在行尾被移除，其前不断。行尾的悬挂段从最后一个
///   非空白内容之后开始：若这段以 U+3000 开头，整段（含其中的可折叠空白与 U+3000）悬挂、
///   段内不断；若以可折叠空白开头，Blink 在这串可折叠空白之后断行（`kAfterSpaceRun`），
///   其后的 U+3000 落到下一行行首。实测 `a␠\u{3000}\u{3000}b` 断成 `a␠|\u{3000}\u{3000}|b`，
///   `a\u{3000}␠\u{3000}b` 断成 `a\u{3000}␠\u{3000}|b`。
fn anywhere_line_break_opportunities(text: &str, white_space: WhiteSpace) -> BTreeSet<usize> {
    let lb_map = maps::line_break();
    let seg = GraphemeClusterSegmenter::new();

    seg.segment_str(text)
        .filter(|&pos| {
            if pos == 0 || pos > text.len() {
                return false;
            }
            if pos == text.len() {
                return true;
            }
            let (Some(prev_ch), Some(next_ch)) =
                (text[..pos].chars().next_back(), text[pos..].chars().next())
            else {
                return false;
            };
            let prev_lb = lb_map.get(prev_ch);
            let next_lb = lb_map.get(next_ch);
            if is_uax14_mandatory_break(prev_lb) {
                return true;
            }
            if is_uax14_mandatory_break(next_lb) {
                return false;
            }
            let next_is_ws = is_css_white_space(next_ch, next_lb);
            match white_space {
                WhiteSpace::BreakSpaces => true,
                WhiteSpace::PreWrap => !(next_is_ws || next_ch == IDEOGRAPHIC_SPACE),
                WhiteSpace::Normal | WhiteSpace::PreLine => {
                    if next_is_ws {
                        return false;
                    }
                    if next_ch != IDEOGRAPHIC_SPACE {
                        return true;
                    }
                    // 向前跳过紧邻的可折叠空白；跳过了至少一个且之前不是 U+3000 才可断。
                    let mut run = text[..pos]
                        .chars()
                        .rev()
                        .skip_while(|&c| is_css_white_space(c, lb_map.get(c)));
                    is_css_white_space(prev_ch, prev_lb) && run.next() != Some(IDEOGRAPHIC_SPACE)
                }
                WhiteSpace::Nowrap | WhiteSpace::Pre => false,
            }
        })
        .collect()
}

/// 仅提取 UAX #14 强制换行类（`BK | CR | LF | NL`）之后的断点（用于 `white-space: pre`）。
fn mandatory_break_opportunities(text: &str) -> BTreeSet<usize> {
    let lb_map = maps::line_break();
    let seg = GraphemeClusterSegmenter::new();
    seg.segment_str(text)
        .filter(|&pos| {
            if pos == 0 || pos > text.len() {
                return false;
            }
            if pos == text.len() {
                return true;
            }
            text[..pos]
                .chars()
                .next_back()
                .is_some_and(|prev_ch| is_uax14_mandatory_break(lb_map.get(prev_ch)))
        })
        .collect()
}

/// 保留无语言参数的断行入口。
pub fn line_break_opportunities(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
) -> BTreeSet<usize> {
    line_break_opportunities_for_lang(text, line_break, word_break, None)
}

/// 行首重新应用 UAX #14 LB20a（`^ (HY | U+2010) × AL`，Unicode 16.0 起 U+2010 归 `HH`）：
/// break-all 允许在连字符前换行，但落在行首的连字符不能与后面的字母分离。`AL` 取 LB1 解析后的类：
/// `AL | HL | AI | SG | XX`，以及非 `Mn`/`Mc` 的 `SA`。
///
/// Chromium 对「两侧都是 ASCII」的字符对走自带的 ASCII 断行表（break-all 下 `-` 与 ASCII 字母之间
/// 可断），不经 ICU，因此这一对都是 ASCII 时不并。Chrome 160 `width: 0` 实测：`ab-cd` → `-|c`，
/// `ab-éc` → `-é`，`аб-вг` → `-в`，`ab-§c` → `-§`，`ab-กขค` → `-ก`，`‐cd` → `‐c`，`a-1` → `-|1`，
/// `ab-Ａc` → `-|Ａ`（ID 不属于 AL）。
pub(crate) fn joins_initial_hyphen(first: &str, rest: &str) -> bool {
    let lb = maps::line_break();
    let (Some(hyphen), Some(next)) = (first.chars().next(), rest.chars().next()) else {
        return false;
    };
    let is_hyphen = hyphen == '\u{2010}' || lb.get(hyphen) == UaxLb::Hyphen;
    let next_is_al = match lb.get(next) {
        UaxLb::Alphabetic
        | UaxLb::HebrewLetter
        | UaxLb::Ambiguous
        | UaxLb::Surrogate
        | UaxLb::Unknown => true,
        UaxLb::ComplexContext => !matches!(
            maps::general_category().get(next),
            GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
        ),
        _ => false,
    };
    is_hyphen && next_is_al && !(hyphen.is_ascii() && next.is_ascii())
}

/// Chromium 在 break-all 下允许复杂文字（原始行断类 `SA`）字素簇的末尾单独换行。
/// 连续组合标记只在最后一个标量前分段，前面的标记随基字整形。Chrome 160 `width: 0` 实测：
/// 泰 `น้|ำ`、`กิ|้`，老挝 `ນ້|ຳ`，缅 `ကျ|ွ`、`မ|ြ`、`န|်`。
///
/// 末标量是隐形叠加符（`Indic_Syllabic_Category = Invisible_Stacker`，如高棉 coeng U+17D2、
/// 缅文 U+1039）时不拆：它把后一个辅音接成下标，Chromium 从不在它前面断行（`ក្ក` 不出现 `ក|្`），
/// 拆开会让下一行以孤立的叠加符开头。
pub(crate) fn complex_break_tail(cluster: &str) -> Option<usize> {
    let (offset, last) = cluster.char_indices().next_back()?;
    if offset == 0
        || maps::indic_syllabic_category().get(last) == IndicSyllabicCategory::InvisibleStacker
    {
        return None;
    }
    let lb = maps::line_break();
    cluster
        .chars()
        .all(|c| lb.get(c) == UaxLb::ComplexContext)
        .then_some(offset)
}

/// 使用 ICU4X（含 ICU 东南亚词典数据）计算逻辑文本中所有允许断行的字节边界集合，
/// 并在断点层面按 UAX #14（Unicode 15.1+ LB19/LB19a）、CSS Text 3 §5.2/§5.3 及 ICU4C CJ 规则修正
/// （默认 `white-space: normal`）。
pub fn line_break_opportunities_for_lang(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
    lang: Option<&str>,
) -> BTreeSet<usize> {
    line_break_opportunities_with_white_space(
        text,
        line_break,
        word_break,
        WhiteSpace::Normal,
        lang,
    )
}

/// 同 [`line_break_opportunities`]，并按 CSS Text 3 `white-space` 调整：`nowrap` 只保留文本末尾，
/// `pre` 只保留强制换行，`line-break: anywhere` 下按 [`anywhere_line_break_opportunities`]
/// 区分悬挂空白。其余 `line-break` 取值不受 `white-space` 影响（`break-spaces` 在空白后追加的
/// 断点未建模）。
pub fn line_break_opportunities_with_white_space(
    text: &str,
    line_break: LineBreak,
    word_break: WordBreak,
    white_space: WhiteSpace,
    lang: Option<&str>,
) -> BTreeSet<usize> {
    if text.is_empty() {
        return BTreeSet::new();
    }

    match white_space {
        WhiteSpace::Nowrap => return BTreeSet::from([text.len()]),
        WhiteSpace::Pre => return mandatory_break_opportunities(text),
        _ => {}
    }

    let profile = resolve_line_break_profile(line_break, lang);

    if profile == LineBreakProfile::Anywhere {
        return anywhere_line_break_opportunities(text, white_space);
    }

    // 底盘使用 ICU4X 1.5：仅启用 Strict/Normal（保持 ja_zh = false 规避 1.5 对 OP/QU 短路与
    // loose IN 漏检左值的缺陷）；`word-break: break-all` 经 `compute_effective_lb` 按 CSS Text 3
    // §5.2 语义将 AL/HL/NU 与原始类 SA 映射为 ID，既避开 ICU4X 1.5 仅改写左操作数及 Strict+BreakAll
    // 误改 CJ 的缺陷，又完整覆盖 `a|(`、`0|$`、`,|b`、`°|C` 等双侧规则。
    let mut opts = LineBreakOptions::default();
    opts.strictness = if profile == LineBreakProfile::Strict {
        LineBreakStrictness::Strict
    } else {
        LineBreakStrictness::Normal
    };
    // ICU4X 1.5 的 KeepAll 同时抑制 HY 和 ID（含 emoji）旁的合法断点。
    // 保留普通分词，在 LB9 折叠后按字母、数字类别抑制词内断点。
    opts.word_option = LineBreakWordOption::Normal;
    opts.ja_zh = false;

    let segmenter = LineSegmenter::new_dictionary_with_options(opts);
    let mut breaks: BTreeSet<usize> = segmenter
        .segment_str(text)
        .filter(|&pos| pos > 0 && pos <= text.len())
        .collect();

    if word_break != WordBreak::BreakAll {
        thai_dictionary_breaks(text, &mut breaks);
    }
    let units = collect_lb_units(text, profile, word_break);
    for i in 1..units.len() {
        let left = units[i - 1];
        let right = units[i];
        let pos = right.byte_start;
        // Blink 先处理可折叠空格串的末端，再对非空白边界应用标点禁断。
        // ICU4X 直接按 LB13 处理会把空格与随后的标点粘在一起，导致整词被挤到下一行。
        if left.raw_lb == UaxLb::Space
            && is_lb13_punctuation(right.eff_lb)
            && matches!(white_space, WhiteSpace::Normal | WhiteSpace::PreLine)
        {
            breaks.insert(pos);
            continue;
        }
        // ICU4X 的词典在 SA 字串末尾额外报告一个边界。LB7 不允许在空格前断行。
        if left.raw_lb == UaxLb::ComplexContext && right.raw_lb == UaxLb::Space {
            breaks.remove(&pos);
            continue;
        }
        if word_break != WordBreak::BreakAll && right.base_char.is_ascii_alphanumeric() {
            // Blink 在 ASCII 路径、单词与表达式中不在斜杠和感叹号后换行。
            if matches!(left.base_char, '/' | '!') {
                breaks.remove(&pos);
                continue;
            }
            if matches!(left.base_char, '-' | '?')
                && i >= 2
                && units[i - 2].base_char.is_ascii_alphanumeric()
            {
                breaks.insert(pos);
                continue;
            }
        }
        if word_break == WordBreak::KeepAll {
            // ICU4X 直接按 ID 禁断时会把 emoji 当成文字。按类别区分符号和字母，
            // 但保留肤色修饰符与 ZWJ 序列的约束。
            if is_letter_or_number(left.gc)
                && is_letter_or_number(right.gc)
                && left.raw_lb != UaxLb::ComplexContext
                && right.raw_lb != UaxLb::ComplexContext
            {
                breaks.remove(&pos);
                continue;
            }
            if !left.ends_with_zwj
                && is_ideographic_or_hangul(left.eff_lb)
                && !is_letter_or_number(left.gc)
                && right.eff_lb == UaxLb::Alphabetic
            {
                breaks.insert(pos);
                continue;
            }
        }
        if !boundary_needs_rule_override(&units, i, profile, word_break) {
            continue;
        }
        if allow_break_at(&units, i, profile, word_break) {
            breaks.insert(pos);
        } else {
            breaks.remove(&pos);
        }
    }

    // 字母重分类不能拆开天城文连写或 emoji 序列。与排版层共用 SA 的簇内分段规则。
    if word_break == WordBreak::BreakAll && !text.is_ascii() {
        let mut start = 0;
        for end in GraphemeClusterSegmenter::new().segment_str(text).skip(1) {
            let cluster = &text[start..end];
            let limit = complex_break_tail(cluster).unwrap_or(cluster.len());
            for (offset, _) in cluster[..limit].char_indices().skip(1) {
                breaks.remove(&(start + offset));
            }
            start = end;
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

fn classify_han_punct(
    ch: char,
    font: &LoadedFont,
    face: &rustybuzz::Face<'_>,
    opts: ShapeOptions<'_>,
) -> HanPunctType {
    let kind = match ch {
        '「' | '『' | '（' | '〔' | '［' | '｛' | '｟' | '〈' | '《' | '【' | '〝' | '‘' | '“' => {
            HanPunctType::Open
        }
        '」' | '』' | '）' | '〕' | '］' | '｝' | '｠' | '〉' | '》' | '】' | '〞' | '〟' | '’'
        | '”' => HanPunctType::Close,
        '、' | '。' | '，' | '．' => HanPunctType::Dot,
        '：' | '；' | '・' => HanPunctType::Colon,
        _ => return HanPunctType::Other,
    };
    // 仅对字体中真正为全宽字形的标点启用 CJK 挤压（避免拉丁字体比例弯引号被误挤）。
    if !font.is_fullwidth_char(ch) {
        return HanPunctType::Other;
    }
    // 同一个全角标点在不同地区字体里可能靠上、居中，或占据整个字身。
    // 用 vert / locl 替换后的墨迹测量，不能拿横排 cmap 的字宽推断竖排留白。
    if opts.vertical && matches!(kind, HanPunctType::Dot | HanPunctType::Colon) {
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(ch.encode_utf8(&mut [0; 4]));
        buffer.set_direction(HbDirection::TopToBottom);
        if let Some(lang) = opts.lang {
            if let Ok(language) = Language::from_str(lang) {
                buffer.set_language(language);
            }
            if let Some(script) = default_script_for_lang(lang) {
                buffer.set_script(script);
            }
        }
        let shaped = rustybuzz::shape(face, &[], buffer);
        if let ([info], [pos]) = (shaped.glyph_infos(), shaped.glyph_positions()) {
            let gid = rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16);
            if let Some(bounds) = face.glyph_bounding_box(gid) {
                let half = -pos.y_advance / 2;
                let top = -pos.y_offset - i32::from(bounds.y_max);
                let bottom = -pos.y_offset - i32::from(bounds.y_min);
                if bottom - top > half {
                    return HanPunctType::Other;
                }
                if bottom > half {
                    // 居中标点可触发相邻字挤压，不能切掉它自己的下半部。
                    return HanPunctType::Colon;
                }
            }
        }
    }
    kind
}

/// 行末超宽时才允许压缩收尾标点，不影响同段中仍放得下的全宽标点。
pub(crate) fn allows_end_trim(ch: char, font: &LoadedFont, opts: ShapeOptions<'_>) -> bool {
    // 行尾空间不足时，Chromium 可压缩闭括号。句读点仅参与相邻标点挤压，
    // 即使字体提供 halt，也不因此额外增加一个能装下句读点的断行机会。
    font.rustybuzz_face(opts.font_weight).is_some_and(|face| {
        matches!(
            classify_han_punct(ch, font, &face, opts),
            HanPunctType::Close
        )
    })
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
    face: &rustybuzz::Face<'_>,
    opts: ShapeOptions<'_>,
) -> Vec<Feature> {
    let classify = |ch: char| classify_han_punct(ch, font, face, opts);
    let chars: Vec<(usize, usize, HanPunctType)> = text
        .char_indices()
        .map(|(s, ch)| (s, s + ch.len_utf8(), classify(ch)))
        .collect();
    if chars.is_empty() {
        return Vec::new();
    }

    let tag = if opts.vertical {
        Tag::from_bytes(b"vhal")
    } else {
        Tag::from_bytes(b"halt")
    };
    let prev_outer = opts.prev_char.map_or(HanPunctType::Other, classify);
    let next_outer = opts.next_char.map_or(HanPunctType::Other, classify);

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
    shape_context_run(text, font, opts, None)
}

/// 视觉段或换行边界不会重置 UAX #24 文字上下文。弱字符在独立的缓冲区里
/// 也应沿用逻辑前文的文字系统，以便选到同一套 OpenType 本地化标点。
pub(crate) fn shape_context_run(
    text: &str,
    font: &LoadedFont,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
) -> ShapedRun {
    use icu_properties::Script as UnicodeScript;

    // 同一字体可能同时覆盖几种文字。HarfBuzz 每个缓冲区只能应用一种脚本的
    // GSUB/GPOS；整段按首字符跑会使混排中后续文字丢失字偶距、组合定位等。
    // Common/Inherited 跟随当前文字，开头的弱字符并入首个有明确脚本的片段。
    let script = maps::script();
    let mut current = previous.map(|c| script.get(c));
    let mut start = 0;
    let mut ranges = Vec::new();
    for (index, ch) in text.char_indices() {
        let sc = script.get(ch);
        if matches!(
            sc,
            UnicodeScript::Common | UnicodeScript::Inherited | UnicodeScript::Unknown
        ) {
            continue;
        }
        if index > 0 && current.is_some_and(|prev| prev != sc) {
            ranges.push(start..index);
            start = index;
        }
        current = Some(sc);
    }
    if ranges.is_empty() {
        return shape_script(text, font, opts, previous, "", "");
    }
    ranges.push(start..text.len());
    if opts.rtl && !opts.vertical {
        ranges.reverse();
    }
    let mut result = ShapedRun {
        font_family: font.family.clone(),
        total_advance: 0.,
        glyphs: Vec::new(),
    };
    for range in ranges {
        let mut local = opts;
        if range.start > 0 {
            local.prev_char = text[..range.start].chars().next_back();
        }
        if range.end < text.len() {
            local.next_char = text[range.end..].chars().next();
        }
        let mut features = Vec::new();
        for feat in opts.extra_features {
            let mut f = *feat;
            f.start = f.start.saturating_sub(range.start as u32);
            f.end = f.end.saturating_sub(range.start as u32);
            if f.end > f.start {
                features.push(f);
            }
        }
        local.extra_features = &features;
        let run = shape_script(
            &text[range.clone()],
            font,
            local,
            previous.filter(|_| range.start == 0),
            &text[..range.start],
            &text[range.end..],
        );
        result.total_advance += run.total_advance;
        result.glyphs.extend(run.glyphs.into_iter().map(|mut g| {
            g.cluster_byte += range.start;
            g
        }));
    }
    result
}

/// rustybuzz 的位置以整数字体单位返回；可变字距在按字号缩放前被取整，
/// 一个字偶就可能差半个设计单位。仅当该字偶确实解释了整形结果时才补回
/// 变体插值的小数，避免误用其他文字、语言或未启用的定位表。
fn pair_fraction(face: &rustybuzz::Face<'_>, left: u16, right: u16, advance: i32) -> Option<f64> {
    use rustybuzz::ttf_parser::{
        gpos::{Device, PairAdjustment, PositioningSubtable},
        GlyphId,
    };
    let left = GlyphId(left);
    let right = GlyphId(right);
    let nominal = i32::from(face.glyph_hor_advance(left)?);
    if nominal == advance {
        return None;
    }
    let tables = face.tables();
    let gpos = tables.gpos?;
    let gdef = tables.gdef?;
    for feature in gpos.features {
        if feature.tag != Tag::from_bytes(b"kern") {
            continue;
        }
        for index in feature.lookup_indices {
            let Some(lookup) = gpos.lookups.get(index) else {
                continue;
            };
            for subtable in lookup.subtables.into_iter::<PositioningSubtable>() {
                let PositioningSubtable::Pair(pair) = subtable else {
                    continue;
                };
                let values = match pair {
                    PairAdjustment::Format1 { coverage, sets } => coverage
                        .get(left)
                        .and_then(|index| sets.get(index))
                        .and_then(|set| set.get(right)),
                    PairAdjustment::Format2 {
                        coverage,
                        classes,
                        matrix,
                    } => coverage
                        .get(left)
                        .and_then(|_| matrix.get((classes.0.get(left), classes.1.get(right)))),
                };
                let Some((value, _)) = values else { continue };
                let Some(Device::Variation(var)) = value.x_advance_device else {
                    continue;
                };
                let delta = gdef.glyph_variation_delta(
                    var.outer_index,
                    var.inner_index,
                    face.variation_coordinates(),
                )?;
                if nominal + i32::from(value.x_advance) + delta.round() as i32 == advance {
                    return Some(f64::from(delta - delta.round()));
                }
            }
        }
    }
    None
}

/// 还原可变字体中 MarkToBase 锚点的小数设计单位。只有两个锚点的
/// 整数差和整形器返回的相对位置都吻合时才采用，避免把未启用的
/// 文字/语言查找表误套到当前字形。此处不改字符前进量。
fn mark_fraction(
    face: &rustybuzz::Face<'_>,
    base: u16,
    mark: u16,
    relative: [i32; 2],
) -> Option<[f64; 2]> {
    use rustybuzz::ttf_parser::{
        gpos::{Device, PositioningSubtable},
        GlyphId,
    };
    let tables = face.tables();
    let gpos = tables.gpos?;
    let gdef = tables.gdef?;
    let delta = |device: Option<Device<'_>>| -> Option<f32> {
        match device {
            Some(Device::Variation(v)) => gdef.glyph_variation_delta(
                v.outer_index,
                v.inner_index,
                face.variation_coordinates(),
            ),
            None => Some(0.),
            _ => None,
        }
    };
    for feature in gpos.features {
        if feature.tag != Tag::from_bytes(b"mark") {
            continue;
        }
        for index in feature.lookup_indices {
            let Some(lookup) = gpos.lookups.get(index) else {
                continue;
            };
            for table in lookup.subtables.into_iter::<PositioningSubtable>() {
                let PositioningSubtable::MarkToBase(t) = table else {
                    continue;
                };
                let Some((class, m)) = t
                    .mark_coverage
                    .get(GlyphId(mark))
                    .and_then(|i| t.marks.get(i))
                else {
                    continue;
                };
                let Some(b) = t
                    .base_coverage
                    .get(GlyphId(base))
                    .and_then(|row| t.anchors.get(row, class))
                else {
                    continue;
                };
                let mut correction = [0.; 2];
                let base_adjust = [delta(b.x_device)?, delta(b.y_device)?];
                let mark_adjust = [delta(m.x_device)?, delta(m.y_device)?];
                let origin = [
                    i32::from(b.x) - i32::from(m.x),
                    i32::from(b.y) - i32::from(m.y),
                ];
                let mut matches = true;
                for axis in 0..2 {
                    let da = base_adjust[axis];
                    let db = mark_adjust[axis];
                    let rounded = da.round() - db.round();
                    if origin[axis] + rounded as i32 != relative[axis] {
                        matches = false;
                        break;
                    }
                    correction[axis] = f64::from(da - db - rounded);
                }
                if matches {
                    return Some(correction);
                }
            }
        }
    }
    None
}

fn shape_script(
    text: &str,
    font: &LoadedFont,
    opts: ShapeOptions<'_>,
    previous: Option<char>,
    before: &str,
    after: &str,
) -> ShapedRun {
    let Some(face) = font.rustybuzz_face(opts.font_weight) else {
        return ShapedRun {
            font_family: font.family.clone(),
            total_advance: 0.0,
            glyphs: Vec::new(),
        };
    };

    let upem = f64::from(face.units_per_em()).max(1.0);
    // Blink 字体缓存用百分之一 CSS px 为精度截断有效字号。只影响字体整形，
    // 不改变盒模型的 em 基准和行高。例如 17.5px × 1.15 以 20.12px 整形。
    let size = crate::fonts::cached_font_size(opts.font_size);
    // 字距和词距从计算样式进入 ShapeResultSpacing 时，先转为 16.16 CSS 像素。
    // 负字距向零截断；累加后再量化会改变后续字形的设备像素相位。
    let text_unit = |px: f32| f64::from(px * 65536.0).trunc() / 65536.0;
    let letter_spacing = text_unit(opts.letter_spacing as f32);
    let word_spacing = text_unit(opts.word_spacing as f32);
    // HarfBuzz 以 16.16 有符号定点像素返回字形度量，先逐字截断再累加。
    // 例如 17.5px 下恰落在 1/64 边界的游标，在放大后会暴露过早舍入的偏差。
    let scaled = |units: i32| -> f64 {
        // 字体后端以单精度返回 CSS 像素。先还原这个精度再转为定点，
        // 否则临近整数的尾数截断后会让绘制笔尖跨过设备子像素边界。
        let pixels = (f64::from(units) * size / upem) as f32;
        text_unit(pixels)
    };

    // GPOS 锚点和附标偏移按字体的 em 缩放到最近的 16.16 定点，
    // 与字体后端返回的字形前进量分开处理。负偏移也不能直接向零截断。
    let offset = |units: i32| (f64::from(units) * size * 65536.0 / upem).round() / 65536.0;
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    // U+200D 等连接字符可能被归入相邻的 Script 段。保留两侧上下文供
    // HarfBuzz 判定连接形式，不在当前段重复输出相邻字符。
    buffer.set_pre_context(before);
    buffer.set_post_context(after);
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

    if let Some(ch) = previous {
        // 只借用 script，不能把前文塞进待绘字串或改变 cluster 的字节偏移。
        let mut context = UnicodeBuffer::new();
        context.add(ch, 0);
        context.guess_segment_properties();
        buffer.set_script(context.script());
    }

    let mut features: Vec<Feature> = Vec::new();
    // CSS Text 3 §8.2：非零 letter-spacing 禁用可选连字（liga / clig）。
    if opts.letter_spacing.abs() > 1e-6 {
        features.push(Feature::new(Tag::from_bytes(b"liga"), 0, ..));
        features.push(Feature::new(Tag::from_bytes(b"clig"), 0, ..));
    }
    if opts.han_kerning {
        features.extend(compute_han_kerning_features(text, font, &face, opts));
    }
    features.extend_from_slice(opts.extra_features);

    let output = rustybuzz::shape(&face, &features, buffer);
    let infos = output.glyph_infos();
    let positions = output.glyph_positions();

    let mut glyphs: Vec<ShapedGlyph> = Vec::with_capacity(infos.len());
    let mut total_advance: f64 = 0.0;

    let variable_kerning = !opts.vertical
        && !opts.rtl
        && face.is_variable()
        && face.variation_coordinates().iter().any(|v| v.get() != 0)
        && !opts
            .extra_features
            .iter()
            .any(|f| f.tag == Tag::from_bytes(b"kern") && f.value == 0);
    for (idx, (info, pos)) in infos.iter().zip(positions.iter()).enumerate() {
        let cluster_byte = info.cluster as usize;
        // 字体后端返回的标称前进先截断到 16.16，GPOS 字距则单独缩放、舍入后
        // 累加。在设计单位合并再缩放会让子像素相位临界点跨越一档。
        // 非默认变体轴的字距保留下方的插值余量；拆分其整数分量会额外舍入一次。
        let mut x_adv = if !opts.vertical && !variable_kerning && pos.x_advance > 0 {
            match face
                .glyph_hor_advance(rustybuzz::ttf_parser::GlyphId(info.glyph_id as u16))
                .map(i32::from)
            {
                Some(base) if base != pos.x_advance => scaled(base) + offset(pos.x_advance - base),
                _ => scaled(pos.x_advance),
            }
        } else {
            scaled(pos.x_advance)
        };
        if variable_kerning && idx + 1 < infos.len() {
            if let Some(fraction) = pair_fraction(
                &face,
                info.glyph_id as u16,
                infos[idx + 1].glyph_id as u16,
                pos.x_advance,
            ) {
                x_adv += fraction * size / upem;
            }
        }
        let mut y_adv = scaled(pos.y_advance);
        let mut x_off = offset(pos.x_offset);
        let mut y_off = offset(pos.y_offset);
        // 同簇、紧随基字且无前进量的附标可直接重建两锚点的相对位置。
        if !opts.rtl
            && !opts.vertical
            && idx > 0
            && pos.x_advance == 0
            && positions[idx - 1].x_advance > 0
            && info.cluster == infos[idx - 1].cluster
            && face.is_variable()
            && face.variation_coordinates().iter().any(|v| v.get() != 0)
        {
            let prev = positions[idx - 1];
            let relative = [
                pos.x_offset + prev.x_advance - prev.x_offset,
                pos.y_offset - prev.y_offset,
            ];
            if let Some([dx, dy]) = mark_fraction(
                &face,
                infos[idx - 1].glyph_id as u16,
                info.glyph_id as u16,
                relative,
            ) {
                x_off += dx * size / upem;
                y_off += dy * size / upem;
            }
        }

        if opts.vertical {
            let mut v_adv = -y_adv;
            if v_adv > 0.0 {
                v_adv += letter_spacing;
                if text[cluster_byte..]
                    .chars()
                    .next()
                    .is_some_and(is_word_separator)
                {
                    v_adv += word_spacing;
                }
            }
            y_adv = -v_adv;
            total_advance += v_adv;
        } else {
            // 仅在有前进宽度的基字形上叠加字距 / 词距（避免附加组合符号被拉开）。
            if x_adv > 0.0 {
                x_adv += letter_spacing;
                if text[cluster_byte..]
                    .chars()
                    .next()
                    .is_some_and(is_word_separator)
                {
                    x_adv += word_spacing;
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
    if let Some(font) = fonts.variation_face(stack, cluster_text) {
        return Some(font);
    }
    let base_ch = cluster_text
        .chars()
        .find(|&c| !c.is_control())
        .or_else(|| cluster_text.chars().next())?;
    let mut first = None;
    for font in fonts.candidates_for_char(stack, base_ch) {
        first.get_or_insert(font);
        if base_ch.len_utf8() == cluster_text.len() && font.has_glyph(base_ch) {
            return Some(font);
        }
        // cmap 没有预组字符时，HarfBuzz 仍可能用基字和组合符号绘出整簇。
        // 同理，仅命中基字不代表组合标记也可绘制，必须整簇检查 .notdef。
        let Some(face) = font.rustybuzz_face(400) else {
            continue;
        };
        let mut input = UnicodeBuffer::new();
        input.push_str(cluster_text);
        input.guess_segment_properties();
        let shaped = rustybuzz::shape(&face, &[], input);
        if !shaped.glyph_infos().is_empty()
            && shaped.glyph_infos().iter().all(|info| info.glyph_id != 0)
        {
            return Some(font);
        }
    }
    first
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

#[cfg(test)]
mod tests {
    use super::{complex_break_tail, joins_initial_hyphen};

    /// Chrome 160 `width: 0` 实测。
    #[test]
    fn initial_hyphen_joins_al_unless_both_ascii() {
        for rest in [
            "вг",
            "éc",
            "ثم",
            "עולם",
            "§c",
            "①c",
            "ⅰc",
            "\u{378}c",
            "กขค",
            "ລາ",
            "កខ",
        ] {
            assert!(joins_initial_hyphen("-", rest), "-{rest}");
        }
        assert!(joins_initial_hyphen("\u{2010}", "éc"));
        assert!(joins_initial_hyphen("\u{2010}", "cd"));
        for rest in ["cd", "1", "١٢", "Ａc", "あい", "\u{e34}"] {
            assert!(!joins_initial_hyphen("-", rest), "-{rest}");
        }
        assert!(!joins_initial_hyphen("\u{2013}", "éc"));
    }

    #[test]
    fn complex_tail_never_splits_before_invisible_stacker() {
        assert_eq!(complex_break_tail("น้ำ"), Some("น้".len()));
        assert_eq!(complex_break_tail("ក្"), None);
        assert_eq!(complex_break_tail("ក\u{1039}"), None);
        assert_eq!(complex_break_tail("ก"), None);
        assert_eq!(complex_break_tail("é"), None);
    }
}
