//! 东南亚文字词典断行：移植 ICU4C `source/common/dictbe.cpp` 的四个词典引擎
//! （`ThaiBreakEngine`、`LaoBreakEngine`、`BurmeseBreakEngine`、`KhmerBreakEngine`），
//! 词典匹配对应 `source/common/dictionarydata.cpp` 的 `BytesDictionaryMatcher`。
//!
//! 四个引擎的 `divideUpDictionaryRange` 是同一段代码，只差字符集、阈值与泰文独有的
//! 后缀（ฯ、ๆ）处理，因此这里写成一份带参数的实现，各文字的参数在同目录的
//! `thai.rs`、`lao.rs`、`burmese.rs`、`khmer.rs`。词表与版本说明见 `data/<文字>/`。
//!
//! 这四种文字的词典段字符都在 BMP 内，UTF-16 码元数等于字符数，因此按字符下标计算，
//! 返回断点时转换成 UTF-8 字节位置。ICU 的 `PossibleWord` 按起点缓存候选，结果只取决于
//! 起点和段尾，这里用按起点记忆的纯函数代替三个轮转槽位。
//!
//! 移植自 ICU dictbe.cpp 与 dictionarydata.cpp，版权与许可见各 `data/<文字>/LICENSE`。
use std::collections::BTreeSet;
use std::sync::OnceLock;

use icu_properties::{maps, GeneralCategoryGroup, LineBreak, Script};

/// `POSSIBLE_WORD_LIST_MAX`：每个起点最多记录的候选词数。
const POSSIBLE_WORD_LIST_MAX: usize = 20;
/// 泰文 PAIYANNOI（ฯ，缩写符）。
const THAI_PAIYANNOI: char = '\u{0e2f}';
/// 泰文 MAIYAMOK（ๆ，重复符）。
const THAI_MAIYAMOK: char = '\u{0e46}';

/// 一种文字的词典引擎参数（对应 dictbe.cpp 各引擎的构造函数与常量）。
pub(super) struct Engine {
    /// 文字名，只用于报错信息。
    pub(super) name: &'static str,
    /// 词典段的文字：段为 `[[:<文字>:]&[:LineBreak=SA:]]` 的极长连续串。
    pub(super) script: Script,
    /// zlib 压缩的 ICU 词典原文件（`.txt`）。
    pub(super) data: &'static [u8],
    /// 解压上限（字节）。
    pub(super) data_limit: usize,
    /// 词典的 `--transform offset-0x....`：字节字典把字符减去该值存成一个字节。
    pub(super) transform_offset: u32,
    /// `*_MIN_WORD_SPAN` 判断：段内字符少于此数时整段不切。泰文用 `utext_moveIndex32`
    /// 后再判 `>= rangeEnd`，实际要求至少 5 个字符；其余三种按 `< 4` 判，要求至少 4 个。
    pub(super) min_chars: usize,
    /// `*_ROOT_COMBINE_THRESHOLD`：前一个词短于此长度时，才考虑把后面的非词并入。
    pub(super) root_combine: usize,
    /// `*_PREFIX_COMBINE_THRESHOLD`：非词与词典词共享的前缀不少于此长度时不并入。
    pub(super) prefix_combine: usize,
    /// `fEndWordSet`（限于段内字符）：可以收尾一个词的字符。
    pub(super) ends_word: fn(char) -> bool,
    /// `fBeginWordSet`：可以开始一个词的字符。
    pub(super) begins_word: fn(char) -> bool,
    /// 是否执行泰文的后缀处理（`fSuffixSet` 非空的只有 `ThaiBreakEngine`）。
    pub(super) thai_suffixes: bool,
    /// 解压、转换并排好序的词表（首次使用时建立）。
    pub(super) words: OnceLock<Vec<Box<[u8]>>>,
}

impl Engine {
    /// 字符是否属于本引擎的词典段：`[[:<文字>:]&[:LineBreak=SA:]]`。
    pub(super) fn in_range(&self, c: char) -> bool {
        maps::line_break().get(c) == LineBreak::ComplexContext
            && maps::script().get(c) == self.script
    }

    /// `BytesDictionaryMatcher::transform`：ZWJ、ZWNJ 映射为 0xFF、0xFE，偏移后在 0..=0xFD 的
    /// 字符映射为该字节，其余返回 `U_SENTINEL`（-1）。`BytesTrie::next` 把负数加 0x100，
    /// 所以 -1 与 ZWJ 一样按 0xFF 匹配。
    fn transform(&self, c: char) -> u8 {
        match c {
            '\u{200d}' => 0xff,
            '\u{200c}' => 0xfe,
            _ => match (c as u32).checked_sub(self.transform_offset) {
                Some(delta) if delta <= 0xfd => delta as u8,
                _ => 0xff,
            },
        }
    }

    /// 按 ICU gendict 的读法取词：去掉 BOM，`#` 起为注释，去掉行尾空白，跳过空行，
    /// 词条取到第一个空白为止（其后是可选的数值）。按转换后的字节排序。
    pub(super) fn dictionary(&self) -> &[Box<[u8]>] {
        self.words.get_or_init(|| {
            let bytes =
                miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(self.data, self.data_limit)
                    .unwrap_or_else(|_| panic!("内嵌{}词典损坏", self.name));
            let text = String::from_utf8(bytes)
                .unwrap_or_else(|_| panic!("内嵌{}词典编码错误", self.name));
            let mut words: Vec<Box<[u8]>> = text
                .trim_start_matches('\u{feff}')
                .lines()
                .filter_map(|line| {
                    let line = line.split('#').next().unwrap_or("").trim_end();
                    let key = line.split(char::is_whitespace).next().unwrap_or("");
                    (!key.is_empty()).then(|| key.chars().map(|c| self.transform(c)).collect())
                })
                .collect();
            words.sort_unstable();
            words.dedup();
            words
        })
    }

    /// 测试用：词表是否收录某个词。
    #[cfg(test)]
    pub(super) fn contains(&self, word: &str) -> bool {
        let key: Vec<u8> = word.chars().map(|c| self.transform(c)).collect();
        self.dictionary()
            .binary_search_by(|w| w.as_ref().cmp(&key[..]))
            .is_ok()
    }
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
    engine: &'static Engine,
    /// 从段首起到整段文本末尾的切片；段尾在其中第一个不属于词典段的字符处。
    text: &'a str,
    /// 已读入的段内字符。
    chars: Vec<char>,
    /// 已读入字符转换后的词典字节。
    bytes: Vec<u8>,
    /// 已读入字符的字节起点。
    offsets: Vec<usize>,
    /// 已读入部分的字节长度。
    scanned: usize,
    /// 是否已扫到段尾。
    complete: bool,
    memo: Vec<Option<Candidates>>,
}

impl<'a> Range<'a> {
    fn new(engine: &'static Engine, text: &'a str) -> Self {
        Self {
            engine,
            text,
            chars: Vec::new(),
            bytes: Vec::new(),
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
                .filter(|&c| self.engine.in_range(c))
            {
                Some(c) => {
                    self.chars.push(c);
                    self.bytes.push(self.engine.transform(c));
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

    /// 段的字节长度（扫到段尾）。
    fn byte_len(&mut self) -> usize {
        self.scan_to(usize::MAX - 1);
        self.scanned
    }

    /// `BytesDictionaryMatcher::matches`：逐字符沿词典前缀前进，记录成词位置；
    /// 失配、到达不再延伸的词（`FINAL_VALUE`）或段尾时停止。
    fn candidates(&mut self, at: usize) -> &Candidates {
        if self.memo[at].is_none() {
            let mut result = Candidates::default();
            let mut pool = self.engine.dictionary();
            let mut k = 0;
            while self.within(at + k) {
                k += 1;
                result.prefix = k;
                let prefix = &self.bytes[at..at + k];
                pool = &pool[pool.partition_point(|word| word.as_ref() < prefix)..];
                let Some(first) = pool.first().filter(|word| word.starts_with(prefix)) else {
                    break;
                };
                if first.as_ref() == prefix {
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

    /// 泰文后缀：下一个位置不起词典词时，把 ฯ（前一个字符不是 ฯ、ๆ）与 ๆ（前一个字符
    /// 不是 ๆ）并入刚找到的词。返回并入的字符数。
    fn thai_suffix(&mut self, end: usize) -> usize {
        if !self.candidates(end).lens.is_empty() {
            return 0;
        }
        let mut at = end;
        let mut uc = Some(self.chars[at]);
        if uc == Some(THAI_PAIYANNOI)
            && !matches!(self.chars[at - 1], THAI_PAIYANNOI | THAI_MAIYAMOK)
        {
            at += 1;
            uc = self.within(at).then(|| self.chars[at]);
        }
        if uc == Some(THAI_MAIYAMOK) && self.chars[at - 1] != THAI_MAIYAMOK {
            at += 1;
        }
        at - end
    }

    /// `divideUpDictionaryRange`：依次把段内断点（不含段首、段尾）的字节偏移交给 `emit`，
    /// `emit` 返回假时停止切分。
    ///
    /// 切分状态只有当前位置 `current`（候选只取决于起点与段尾），所以两次切分一旦在同一
    /// 位置相遇，之后的断点必然相同；行首重切据此在与旧断点汇合处提前停止。
    fn divide(&mut self, mut emit: impl FnMut(usize) -> bool) {
        let engine = self.engine;
        if !self.within(engine.min_chars - 1) {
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
            if self.within(current + word) && word < engine.root_combine {
                let next = self.candidates(current + word);
                if next.lens.is_empty() && (word == 0 || next.prefix < engine.prefix_combine) {
                    let mut at = current + word;
                    loop {
                        let pc = self.chars[at];
                        at += 1;
                        if !self.within(at) {
                            break;
                        }
                        if (engine.ends_word)(pc)
                            && (engine.begins_word)(self.chars[at])
                            && !self.candidates(at).lens.is_empty()
                        {
                            break;
                        }
                    }
                    word = at - current;
                }
            }
            // 不在组合标记前断开（`fMarkSet`，段内只有组合标记）。
            while self.within(current + word)
                && GeneralCategoryGroup::Mark
                    .contains(maps::general_category().get(self.chars[current + word]))
            {
                word += 1;
            }
            if engine.thai_suffixes && word > 0 && self.within(current + word) {
                word += self.thai_suffix(current + word);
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

/// 字符所属的词典引擎：Line_Break=SA 且文字为泰、老挝、缅甸、高棉之一。
fn engine_for(c: char) -> Option<&'static Engine> {
    if maps::line_break().get(c) != LineBreak::ComplexContext {
        return None;
    }
    let engine = match maps::script().get(c) {
        Script::Thai => &super::thai::ENGINE,
        Script::Lao => &super::lao::ENGINE,
        Script::Myanmar => &super::burmese::ENGINE,
        Script::Khmer => &super::khmer::ENGINE,
        _ => return None,
    };
    Some(engine)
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

/// 段落级断点：每个词典段从段首起切分，替换段内原有断点。
pub(super) fn dictionary_breaks(text: &str, breaks: &mut BTreeSet<usize>) {
    let mut start = 0;
    while let Some((i, engine)) = text[start..]
        .char_indices()
        .find_map(|(i, c)| engine_for(c).map(|engine| (i, engine)))
    {
        let base = start + i;
        let mut range = Range::new(engine, &text[base..]);
        let end = base + range.byte_len();
        remove_between(breaks, base + 1, end);
        range.divide(|offset| {
            breaks.insert(base + offset);
            true
        });
        start = end;
    }
}

/// 行首落在词典段内部时，从行首重切该段剩余部分；返回断点可能改变的字节区间
/// （开区间两端的断点不变），行首不在词典段内部时返回 `None`。
///
/// Blink `LineBreaker` 在每行开头调用 `LazyLineBreakIterator::SetStartOffset`，ICU 断行器
/// 只看到行首之后的文本，词典段因此从行首重新开始切分（例如剩余字符不够两个词时整段
/// 不再断开）。段内原有断点都是此前某次（起点更早的）切分经过的位置，新切分落到其中
/// 任一位置后结果与旧断点一致，在那里停止。
pub(super) fn resegment_from(
    text: &str,
    start: usize,
    breaks: &mut BTreeSet<usize>,
) -> Option<std::ops::Range<usize>> {
    let (Some(before), Some(after)) = (text.get(..start), text.get(start..)) else {
        return None;
    };
    let engine = after.chars().next().and_then(engine_for)?;
    if !before
        .chars()
        .next_back()
        .is_some_and(|c| engine.in_range(c))
    {
        return None;
    }
    let mut range = Range::new(engine, after);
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
pub(super) mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// 把整段文本按段落级词典断点切成词。
    pub(in crate::text) fn words(text: &str) -> Vec<&str> {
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

    /// 先按整段切分，再把 `line_start` 处当作新行行首重切，返回切出的词。
    pub(in crate::text) fn words_after_line_start<'a>(
        text: &'a str,
        line_start: &str,
    ) -> Vec<&'a str> {
        let mut breaks = BTreeSet::new();
        dictionary_breaks(text, &mut breaks);
        let start = text.find(line_start).unwrap();
        assert!(breaks.contains(&start), "行首 {start} 应是整段断点");
        resegment_from(text, start, &mut breaks);
        let mut out = Vec::new();
        let mut last = 0;
        for b in breaks.into_iter().chain([text.len()]) {
            out.push(&text[last..b]);
            last = b;
        }
        out
    }

    /// 内嵌词典与 Chromium 所用原文件逐字节一致。
    pub(in crate::text) fn assert_dictionary_sha256(engine: &Engine, expected: &str) {
        let bytes =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(engine.data, engine.data_limit)
                .unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(bytes)), expected);
    }

    /// 在旧断点处提前停止的增量重切，与从行首完整重切到段尾的结果一致；
    /// 逐个行首连续重切（与排版一致）也保持一致。
    pub(in crate::text) fn assert_incremental_resegmentation(text: &str) {
        let mut lines = BTreeSet::new();
        dictionary_breaks(text, &mut lines);
        for (start, _) in text.char_indices().skip(1) {
            let mut incremental = lines.clone();
            let changed = resegment_from(text, start, &mut incremental);
            let mut full = lines.clone();
            if let Some(changed) = &changed {
                let engine = engine_for(text[start..].chars().next().unwrap()).unwrap();
                let mut range = Range::new(engine, &text[start..]);
                let run_end = start + range.byte_len();
                remove_between(&mut full, start + 1, run_end);
                range.divide(|offset| {
                    full.insert(start + offset);
                    true
                });
                assert!(changed.start == start && changed.end <= run_end);
            }
            assert_eq!(incremental, full, "行首 {start}");
            lines = incremental;
        }
    }

    #[test]
    fn transform_matches_bytes_dictionary_matcher() {
        let lao = &crate::text::lao::ENGINE;
        assert_eq!(lao.transform('\u{0e81}'), 0x01);
        assert_eq!(lao.transform('\u{200d}'), 0xff);
        assert_eq!(lao.transform('\u{200c}'), 0xfe);
        // 偏移后超出 0..=0xFD 的字符按 U_SENTINEL 处理，BytesTrie 当作 0xFF。
        let burmese = &crate::text::burmese::ENGINE;
        assert_eq!(burmese.transform('\u{aa60}'), 0xff);
    }
}
