//! 老挝文词典断行：移植 ICU4C `LaoBreakEngine`，词表用 Chromium 保留的 ICU 69-1 精简版
//! （见 data/lao）。算法逐段对应 icu4c `source/common/dictbe.cpp` 的
//! `LaoBreakEngine::divideUpDictionaryRange` 与 `PossibleWord`，词典匹配对应
//! `source/common/dictionarydata.cpp` 的 `matches`。
//!
//! 老挝文全部在 BMP 内，UTF-16 码元数等于字符数，因此按字符下标计算，返回断点时转换成
//! UTF-8 字节位置。ICU 的 `PossibleWord` 按起点缓存候选，结果只取决于起点和段尾，
//! 这里用按起点记忆的纯函数代替三个轮转槽位。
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
struct Range<'a> {
    run: &'a str,
    /// 每个字符的字节起点，末尾补段长。
    offsets: Vec<usize>,
    memo: Vec<Option<Candidates>>,
}

impl<'a> Range<'a> {
    fn new(run: &'a str) -> Self {
        let mut offsets: Vec<usize> = run.char_indices().map(|(i, _)| i).collect();
        let n = offsets.len();
        offsets.push(run.len());
        Self {
            run,
            offsets,
            memo: (0..=n).map(|_| None).collect(),
        }
    }

    fn len(&self) -> usize {
        self.offsets.len() - 1
    }

    /// `UCharsDictionaryMatcher::matches`：逐字符沿词典前缀前进，记录成词位置；
    /// 失配、到达不再延伸的词（`FINAL_VALUE`）或段尾时停止。
    fn candidates(&mut self, at: usize) -> &Candidates {
        let Self { run, offsets, memo } = self;
        let end = offsets.len() - 1;
        memo[at].get_or_insert_with(|| {
            let mut result = Candidates::default();
            let mut pool = dictionary();
            let mut k = 0;
            while at + k < end {
                k += 1;
                result.prefix = k;
                let prefix = &run[offsets[at]..offsets[at + k]];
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
            result
        })
    }

    fn lens(&mut self, at: usize) -> Vec<usize> {
        self.candidates(at).lens.clone()
    }

    /// 多个候选时的三词前瞻：从最长候选往回试，能接第二个词的候选记为首选；
    /// 第二个词还能接第三个词（或第二个词直达段尾）时立即采用。都不行就保留最后标记的候选。
    fn choose(&mut self, at: usize, lens: &[usize]) -> usize {
        let n = self.len();
        let mut mark = lens.len() - 1;
        if at + lens[mark] >= n {
            return mark;
        }
        for i in (0..lens.len()).rev() {
            let second_at = at + lens[i];
            let second = self.lens(second_at);
            let Some(&longest) = second.last() else {
                continue;
            };
            mark = i;
            if second_at + longest >= n {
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

    /// `divideUpDictionaryRange`：返回段内断点的字符下标（不含段首、段尾）。
    fn divide(&mut self) -> Vec<usize> {
        let n = self.len();
        let mut breaks = Vec::new();
        if n < MIN_WORD_SPAN {
            return breaks;
        }
        let chars: Vec<char> = self.run.chars().collect();
        let mut current = 0;
        while current < n {
            let lens = self.lens(current);
            let mut word = match lens.len() {
                0 => 0,
                1 => lens[0],
                _ => lens[self.choose(current, &lens)],
            };
            // 后面不是词典词时，把它并入不超过阈值的短词（或单独成段），直到出现
            // 「可收尾字符 + 可起词字符」且后者能起词典词的位置。
            if current + word < n && word < ROOT_COMBINE_THRESHOLD {
                let next = self.candidates(current + word);
                if next.lens.is_empty() && (word == 0 || next.prefix < PREFIX_COMBINE_THRESHOLD) {
                    let mut at = current + word;
                    loop {
                        let pc = chars[at];
                        at += 1;
                        if at >= n {
                            break;
                        }
                        if ends_word(pc)
                            && begins_word(chars[at])
                            && !self.candidates(at).lens.is_empty()
                        {
                            break;
                        }
                    }
                    word = at - current;
                }
            }
            // 不在组合标记前断开。
            while current + word < n && is_mark(chars[current + word]) {
                word += 1;
            }
            current += word;
            breaks.push(current);
        }
        // 段尾不算段内断点。
        if breaks.last().is_some_and(|&b| b >= n) {
            breaks.pop();
        }
        breaks
    }
}

/// 用 ICU 算法重切 `run`，以 `base` 为字节偏移替换 `breaks` 中段内的断点。
fn split(run: &str, base: usize, breaks: &mut BTreeSet<usize>) {
    let mut range = Range::new(run);
    let found = range.divide();
    for &offset in &range.offsets[1..range.len()] {
        breaks.remove(&(base + offset));
    }
    breaks.extend(found.into_iter().map(|i| base + range.offsets[i]));
}

/// 段落级断点：每个老挝文词典段从段首起切分。
pub(super) fn dictionary_breaks(text: &str, breaks: &mut BTreeSet<usize>) {
    let mut start = 0;
    while let Some(i) = text[start..].find(in_range) {
        let base = start + i;
        let run = text[base..]
            .split(|c| !in_range(c))
            .next()
            .unwrap_or_default();
        start = base + run.len();
        split(run, base, breaks);
    }
}

/// 行首落在老挝文词典段内部时，从行首重切该段剩余部分。
///
/// Blink `LineBreaker` 在每行开头调用 `LazyLineBreakIterator::SetStartOffset`，ICU 断行器
/// 只看到行首之后的文本，词典段因此从行首重新开始切分（例如剩余不足 `MIN_WORD_SPAN`
/// 个字符时整段不再断开）。
pub(super) fn resegment_from(text: &str, start: usize, breaks: &mut BTreeSet<usize>) {
    let (Some(before), Some(after)) = (text.get(..start), text.get(start..)) else {
        return;
    };
    if !(before.chars().next_back().is_some_and(in_range)
        && after.chars().next().is_some_and(in_range))
    {
        return;
    }
    let run = after.split(|c| !in_range(c)).next().unwrap_or_default();
    split(run, start, breaks);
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
}
