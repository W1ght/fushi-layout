//! Chromium 158 使用精简版高棉词典和相应的三词前瞻参数。
//! 词表、许可和版本见 data/khmer。所有候选按字符下标计算，返回断点时转换成 UTF-8 字节位置。
use std::collections::BTreeSet;
use std::sync::OnceLock;

use icu_properties::{maps, GeneralCategory, LineBreak, Script};

const DATA: &[u8] = include_bytes!("../../data/khmer/khmerdict.txt.zlib");
const ROOT_LIMIT: usize = 10;
const PREFIX_LIMIT: usize = 5;

fn dictionary() -> &'static [&'static str] {
    static TEXT: OnceLock<String> = OnceLock::new();
    static WORDS: OnceLock<Vec<&'static str>> = OnceLock::new();
    WORDS.get_or_init(|| {
        let text = TEXT.get_or_init(|| {
            let bytes = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(DATA, 512 * 1024)
                .expect("内嵌高棉词典损坏");
            String::from_utf8(bytes).expect("内嵌高棉词典编码错误")
        });
        let mut words: Vec<_> = text
            .lines()
            .filter(|s| !s.starts_with('#') && !s.is_empty())
            .collect();
        words.sort_unstable();
        words
    })
}

#[derive(Default)]
struct Candidates {
    ends: Vec<usize>,
    prefix: usize,
}

fn candidates(text: &str, offsets: &[usize], at: usize) -> Candidates {
    let mut result = Candidates::default();
    let mut pool = dictionary();
    for end in at + 1..offsets.len() {
        let prefix = &text[offsets[at]..offsets[end]];
        pool = &pool[pool.partition_point(|&word| word < prefix)..];
        let Some(&word) = pool.first().filter(|w| w.starts_with(prefix)) else {
            break;
        };
        result.prefix = end - at;
        if word == prefix {
            result.ends.push(end);
        }
    }
    result
}

/// 优先能直接抵达段末或再接两个词的候选。若都不能，优先能接一个词的候选。
fn choose(words: &[Candidates], at: usize) -> usize {
    let n = words.len();
    let mut best = words[at].ends.last().copied().unwrap_or(at);
    for &end in words[at].ends.iter().rev() {
        if end == n {
            return end;
        }
        if !words[end].ends.is_empty() {
            best = end;
            if words[end]
                .ends
                .iter()
                .any(|&third| third == n || !words[third].ends.is_empty())
            {
                break;
            }
        }
    }
    best
}

fn split(run: &str, base: usize, breaks: &mut BTreeSet<usize>) {
    let (mut offsets, chars): (Vec<_>, Vec<_>) = run.char_indices().unzip();
    let n = chars.len();
    if n < 2 {
        return;
    }
    // 只替换同一文字段内部的词典断点，标点、空白和跨文字边界仍由 ICU4X 处理。
    for &offset in &offsets[1..] {
        breaks.remove(&(base + offset));
    }
    if n < 4 {
        return;
    }
    offsets.push(run.len());
    let words: Vec<_> = (0..n).map(|i| candidates(run, &offsets, i)).collect();
    let mut at = 0;
    while at < n {
        let mut next = choose(&words, at);
        if next < n
            && next - at < ROOT_LIMIT
            && words[next].ends.is_empty()
            && (next == at || words[next].prefix < PREFIX_LIMIT)
        {
            // 不识别的文字跟前面的短词合并，直到能从独立字母重新分词。coeng 不能收尾。
            next += 1;
            while next < n
                && (words[next].ends.is_empty()
                    || chars[next - 1] == '\u{17d2}'
                    || !matches!(chars[next], '\u{1780}'..='\u{17b3}'))
            {
                next += 1;
            }
        }
        while next < n
            && matches!(
                maps::general_category().get(chars[next]),
                GeneralCategory::NonspacingMark
                    | GeneralCategory::SpacingMark
                    | GeneralCategory::EnclosingMark
            )
        {
            next += 1;
        }
        if next < n {
            breaks.insert(base + offsets[next]);
        }
        at = next;
    }
}

pub(super) fn dictionary_breaks(text: &str, breaks: &mut BTreeSet<usize>) {
    let is_khmer = |c: char| {
        maps::script().get(c) == Script::Khmer
            && maps::line_break().get(c) == LineBreak::ComplexContext
    };
    let mut start = 0;
    while let Some(i) = text[start..].find(is_khmer) {
        let base = start + i;
        let run = text[base..].split(|c| !is_khmer(c)).next().unwrap();
        start = base + run.len();
        split(run, base, breaks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn matches_chromium_dictionary() {
        let bytes =
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(DATA, 512 * 1024).unwrap();
        assert_eq!(
            format!("{:x}", Sha256::digest(bytes)),
            "d06150c5e27b1852f89198de7e84f5b71fb9250f0735acd6d0526f343226bed5"
        );
    }
}
