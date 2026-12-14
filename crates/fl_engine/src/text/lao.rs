//! 老挝文词典断行：移植 ICU4C `LaoBreakEngine`，词表用 Chromium 保留的 ICU 69-1 精简版
//! （见 data/lao）。算法逐段对应 icu4c `source/common/dictbe.cpp` 的
//! `LaoBreakEngine::divideUpDictionaryRange` 与 `PossibleWord`，词典匹配对应
//! `source/common/dictionarydata.cpp` 的 `matches`。
//!
//! 老挝文全部在 BMP 内，UTF-16 码元数等于字符数，因此按字符下标计算，返回断点时转换成
//! UTF-8 字节位置。ICU 的 `PossibleWord` 按起点缓存候选，结果只取决于起点和段尾，
//! 这里用按起点记忆的纯函数代替三个轮转槽位。
//!
//! 移植自 ICU dictbe.cpp，版权与许可见 data/lao/LICENSE。
use std::collections::BTreeSet;
use std::sync::OnceLock;

use icu_properties::{maps, GeneralCategoryGroup, LineBreak, Script};

const DATA: &[u8] = include_bytes!("../../data/lao/laodict.txt.zlib");
/// `LAO_ROOT_COMBINE_THRESHOLD`：前一个词短于此长度时，才考虑把后面的非词并入。
const ROOT_COMBINE_THRESHOLD: usize = 3;
/// `LAO_PREFIX_COMBINE_THRESHOLD`：非词与词典词共享的前缀不少于此长度时不并入。
const PREFIX_COMBINE_THRESHOLD: usize = 3;
/// `LAO_MIN_WORD_SPAN`（`LAO_MIN_WORD * 2`）：短于此长度的词典段不切分。
const MIN_WORD_SPAN: usize = 4;
/// `POSSIBLE_WORD_LIST_MAX`：每个起点最多记录的候选词数。
const POSSIBLE_WORD_LIST_MAX: usize = 20;

/// 解压并按字节序排好的词表。ICU gendict 跳过空行与 `#` 注释行，行首空白和 BOM 不算内容。
fn dictionary() -> &'static [&'static str] {
    static TEXT: OnceLock<String> = OnceLock::new();
    static WORDS: OnceLock<Vec<&'static str>> = OnceLock::new();
    WORDS.get_or_init(|| {
        let text = TEXT.get_or_init(|| {
            let bytes = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(DATA, 512 * 1024)
                .expect("内嵌老挝文词典损坏");
            String::from_utf8(bytes).expect("内嵌老挝文词典编码错误")
        });
        let mut words: Vec<&str> = text
            .lines()
            .map(|line| line.trim_start_matches('\u{feff}').trim())
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        words.sort_unstable();
        words.dedup();
        words
    })
}

/// 词典段：`[[:Laoo:]&[:LineBreak=SA:]]`。
fn in_range(c: char) -> bool {
    maps::script().get(c) == Script::Lao && maps::line_break().get(c) == LineBreak::ComplexContext
}

/// `fMarkSet`：段内的组合标记（U+0020 不会出现在段内）。
fn is_mark(c: char) -> bool {
    GeneralCategoryGroup::Mark.contains(maps::general_category().get(c))
}

/// `fEndWordSet`：段内除前置元音 U+0EC0..U+0EC4 以外的字符。
fn ends_word(c: char) -> bool {
    !matches!(c, '\u{0ec0}'..='\u{0ec4}')
}

/// `fBeginWordSet`：基本辅音、双字辅音与前置元音。
fn begins_word(c: char) -> bool {
    matches!(c, '\u{0e81}'..='\u{0eae}' | '\u{0edc}'..='\u{0edd}' | '\u{0ec0}'..='\u{0ec4}')
}

/// 某个起点的候选词（`PossibleWord::candidates` 的结果）。
#[derive(Default)]
struct Candidates {
    /// 候选词长度（字符数），由短到长。
    lens: Vec<usize>,
    /// `longestPrefix()`：ICU 先计数再判失配，所以包含第一个失配字符。
    prefix: usize,
}

/// 一个词典段及其按起点记忆的候选。
///
/// 段尾按需向后扫描确定：行首重切通常几个词之后就与旧断点汇合，不必每次都把行首到
/// 段尾的字符、偏移与候选表整段建出来（否则无空格的长段落会退化成平方级）。
struct Range<'a> {
    /// 从段首起到整段文本末尾的切片；段尾在其中第一个不属于词典段的字符处。
    text: &'a str,
    /// 已读入的段内字符。
    chars: Vec<char>,
    /// 已读入字符的字节起点。
    offsets: Vec<usize>,
    /// 已读入部分的字节长度。
    scanned: usize,
    /// 是否已扫到段尾。
    complete: bool,
    memo: Vec<Option<Candidates>>,
}

impl<'a> Range<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            chars: Vec::new(),
            offsets: Vec::new(),
            scanned: 0,
            complete: false,
            memo: Vec::new(),
        }
    }

    /// 向后读入，直到第 `i` 个字符已读入或已到段尾。
    fn scan_to(&mut self, i: usize) {
        while !self.complete && self.chars.len() <= i {
            match self.text[self.scanned..]
                .chars()
                .next()
                .filter(|&c| in_range(c))
            {
                Some(c) => {
                    self.chars.push(c);
                    self.offsets.push(self.scanned);
                    self.memo.push(None);
                    self.scanned += c.len_utf8();
                }
                None => {
                    // 段尾位置也可能被查询候选（结果为空）。
                    self.memo.push(None);
                    self.complete = true;
                }
            }
        }
    }

    /// 字符下标 `i` 是否仍在段内（ICU 的 `i < rangeEnd`）。
    fn within(&mut self, i: usize) -> bool {
        self.scan_to(i);
        i < self.chars.len()
    }

    /// 段内字符下标 `i`（或恰为段长）对应的字节偏移。
    fn offset(&mut self, i: usize) -> usize {
        if self.within(i) {
            self.offsets[i]
        } else {
            self.scanned
        }
    }

    /// 段的字节长度（扫到段尾）。
    fn byte_len(&mut self) -> usize {
        self.scan_to(usize::MAX - 1);
        self.scanned
    }

    /// `UCharsDictionaryMatcher::matches`：逐字符沿词典前缀前进，记录成词位置；
    /// 失配、到达不再延伸的词（`FINAL_VALUE`）或段尾时停止。
    fn candidates(&mut self, at: usize) -> &Candidates {
        if self.memo[at].is_none() {
            let text = self.text;
            let from = self.offsets[at];
            let mut result = Candidates::default();
            let mut pool = dictionary();
            let mut k = 0;
            while self.within(at + k) {
                k += 1;
                result.prefix = k;
                let to = self.offset(at + k);
                let prefix = &text[from..to];
                pool = &pool[pool.partition_point(|&word| word < prefix)..];
                let Some(&first) = pool.first().filter(|word| word.starts_with(prefix)) else {
                    break;
                };
                if first == prefix {
                    if result.lens.len() < POSSIBLE_WORD_LIST_MAX {
                        result.lens.push(k);
                    }
                    if !pool.get(1).is_some_and(|word| word.starts_with(prefix)) {
                        break;
                    }
                }
            }
            self.memo[at] = Some(result);
        }
        self.memo[at].get_or_insert_with(Candidates::default)
    }

    fn lens(&mut self, at: usize) -> Vec<usize> {
        self.candidates(at).lens.clone()
    }

    /// 多个候选时的三词前瞻：从最长候选往回试，能接第二个词的候选记为首选；
    /// 第二个词还能接第三个词（或第二个词直达段尾）时立即采用。都不行就保留最后标记的候选。
    fn choose(&mut self, at: usize, lens: &[usize]) -> usize {
        let mut mark = lens.len() - 1;
        if !self.within(at + lens[mark]) {
            return mark;
        }
        for i in (0..lens.len()).rev() {
            let second_at = at + lens[i];
            let second = self.lens(second_at);
            let Some(&longest) = second.last() else {
                continue;
            };
            mark = i;
            if !self.within(second_at + longest) {
                return mark;
            }
            if second
                .iter()
                .rev()
                .any(|&len| !self.candidates(second_at + len).lens.is_empty())
            {
                return mark;
            }
        }
        mark
    }

    /// `divideUpDictionaryRange`：依次把段内断点（不含段首、段尾）的字节偏移交给 `emit`，
    /// `emit` 返回假时停止切分。
    ///
    /// 切分状态只有当前位置 `current`（候选只取决于起点与段尾），所以两次切分一旦在同一
    /// 位置相遇，之后的断点必然相同；行首重切据此在与旧断点汇合处提前停止。
    fn divide(&mut self, mut emit: impl FnMut(usize) -> bool) {
        if !self.within(MIN_WORD_SPAN - 1) {
            return;
        }
        let mut current = 0;
        while self.within(current) {
            let lens = self.lens(current);
            let mut word = match lens.len() {
                0 => 0,
                1 => lens[0],
                _ => lens[self.choose(current, &lens)],
            };
            // 后面不是词典词时，把它并入不超过阈值的短词（或单独成段），直到出现
            // 「可收尾字符 + 可起词字符」且后者能起词典词的位置。
            if self.within(current + word) && word < ROOT_COMBINE_THRESHOLD {
                let next = self.candidates(current + word);
                if next.lens.is_empty() && (word == 0 || next.prefix < PREFIX_COMBINE_THRESHOLD) {
                    let mut at = current + word;
                    loop {
                        let pc = self.chars[at];
                        at += 1;
                        if !self.within(at) {
                            break;
                        }
                        if ends_word(pc)
                            && begins_word(self.chars[at])
                            && !self.candidates(at).lens.is_empty()
                        {
                            break;
                        }
                    }
                    word = at - current;
                }
            }
            // 不在组合标记前断开。
            while self.within(current + word) && is_mark(self.chars[current + word]) {
                word += 1;
            }
            current += word;
            // 段尾不算段内断点。
            if !self.within(current) {
                break;
            }
            if !emit(self.offsets[current]) {
                return;
            }
        }
    }
}

/// 删除 `breaks` 中位于 `lo..hi` 的断点。
fn remove_between(breaks: &mut BTreeSet<usize>, lo: usize, hi: usize) {
    if lo >= hi {
        return;
    }
    let stale: Vec<usize> = breaks.range(lo..hi).copied().collect();
    for b in stale {
        breaks.remove(&b);
    }
}

/// 段落级断点：每个老挝文词典段从段首起切分，替换段内原有断点。
pub(super) fn dictionary_breaks(text: &str, breaks: &mut BTreeSet<usize>) {
    let mut start = 0;
    while let Some(i) = text[start..].find(in_range) {
        let base = start + i;
        let mut range = Range::new(&text[base..]);
        let end = base + range.byte_len();
        remove_between(breaks, base + 1, end);
        range.divide(|offset| {
            breaks.insert(base + offset);
            true
        });
        start = end;
    }
}

/// 行首落在老挝文词典段内部时，从行首重切该段剩余部分；返回断点可能改变的字节区间
/// （开区间两端的断点不变），行首不在词典段内部时返回 `None`。
///
/// Blink `LineBreaker` 在每行开头调用 `LazyLineBreakIterator::SetStartOffset`，ICU 断行器
/// 只看到行首之后的文本，词典段因此从行首重新开始切分（例如剩余不足 `MIN_WORD_SPAN`
/// 个字符时整段不再断开）。段内原有断点都是此前某次（起点更早的）切分经过的位置，
/// 新切分落到其中任一位置后结果与旧断点一致，在那里停止。
pub(super) fn resegment_from(
    text: &str,
    start: usize,
    breaks: &mut BTreeSet<usize>,
) -> Option<std::ops::Range<usize>> {
    let (Some(before), Some(after)) = (text.get(..start), text.get(start..)) else {
        return None;
    };
    if !(before.chars().next_back().is_some_and(in_range)
        && after.chars().next().is_some_and(in_range))
    {
        return None;
    }
    let mut range = Range::new(after);
    let mut last = start;
    let mut joined = None;
    range.divide(|offset| {
        let at = start + offset;
        remove_between(breaks, last + 1, at);
        if breaks.contains(&at) {
            joined = Some(at);
            return false;
        }
        breaks.insert(at);
        last = at;
        true
    });
    let end = joined.unwrap_or_else(|| {
        let end = start + range.byte_len();
        remove_between(breaks, last + 1, end);
        end
    });
    Some(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn words(text: &str) -> Vec<&str> {
        let mut breaks = BTreeSet::new();
        dictionary_breaks(text, &mut breaks);
        let mut out = Vec::new();
        let mut last = 0;
        for b in breaks.into_iter().chain([text.len()]) {
            out.push(&text[last..b]);
            last = b;
        }
        out
    }

    #[test]
    fn matches_chromium_dictionary() {
        let bytes =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(DATA, 512 * 1024).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(bytes)),
            "d2c4f10b0e80abaa59ef7dcdac0d1adedb785e2f4f40f4f7ff79f87e36bb55f2"
        );
        assert!(dictionary().contains(&"ການ"));
        assert!(!dictionary().contains(&"ການຕັດ"));
    }

    /// 下列切分均为 Chromium 的 `Intl.v8BreakIterator`（line）实测结果。
    #[test]
    fn follows_icu_lao_break_engine() {
        // 精简词表里没有「ການຕັດ」，ICU4X 的新词表会把它当一个词。
        assert_eq!(words("ດັ່ງນັ້ນການຕັດແຖວ"), ["ດັ່ງນັ້ນ", "ການ", "ຕັດ", "ແຖວ"]);
        // 非词并入前面的短词，直到能重新起词；组合标记不与基字分开。
        assert_eq!(
            words("ຄັ້ງດາລາຮຸ້ນກດູຊັງຮຕູ"),
            ["ຄັ້ງ", "ດາລາ", "ຮຸ້ນ", "ກ", "ດູ", "ຊັງ", "ຮ", "ຕູ"]
        );
        // 少于四个字符的段不切。
        assert_eq!(words("ສລະ"), ["ສລະ"]);
    }

    /// Chromium `width: 0` 实测：行首在「ຮ|ຕູ」前一段的「ຮ」处，剩下三个字符不再断开。
    #[test]
    fn line_start_restarts_the_dictionary_range() {
        let text = "ຄັ້ງດາລາຮຸ້ນກດູຊັງຮຕູ";
        let mut breaks = BTreeSet::new();
        dictionary_breaks(text, &mut breaks);
        let start = text.find("ຮຕູ").unwrap();
        assert!(breaks.contains(&start) && breaks.contains(&(start + "ຮ".len())));
        resegment_from(text, start, &mut breaks);
        assert!(breaks.contains(&start));
        assert!(!breaks.contains(&(start + "ຮ".len())));
    }

    /// 在旧断点处提前停止的增量重切，与从行首完整重切到段尾的结果一致。
    #[test]
    fn incremental_resegmentation_matches_full_division() {
        let text = "ດັ່ງນັ້ນການຕັດແຖວຄັ້ງດາລາຮຸ້ນກດູຊັງຮຕູສລະ ຄັ້ງດາລາການຕັດ";
        let mut lines = BTreeSet::new();
        dictionary_breaks(text, &mut lines);
        for (start, _) in text.char_indices().skip(1) {
            let mut incremental = lines.clone();
            let changed = resegment_from(text, start, &mut incremental);
            let mut full = lines.clone();
            let run_end = start
                + text[start..]
                    .find(|c| !in_range(c))
                    .unwrap_or(text.len() - start);
            if changed.is_some() {
                remove_between(&mut full, start + 1, run_end);
                Range::new(&text[start..]).divide(|offset| {
                    full.insert(start + offset);
                    true
                });
            }
            assert_eq!(incremental, full, "行首 {start}");
            if let Some(changed) = changed {
                assert!(changed.start == start && changed.end <= run_end);
            }
            // 逐个行首连续重切（与排版一致）也保持一致。
            lines = incremental;
        }
    }
}
