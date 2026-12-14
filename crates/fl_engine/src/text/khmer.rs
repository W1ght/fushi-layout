//! 高棉文词典断行：ICU4C `KhmerBreakEngine` 的参数，按 Chromium `patches/khmer-dictbe.patch`
//! 放宽阈值以配合精简词表（见 data/khmer）。切分算法见 `dictbe.rs`。
//!
//! 移植自 ICU dictbe.cpp，版权与许可见 data/khmer/LICENSE。
use std::sync::OnceLock;

use icu_properties::Script;

use super::dictbe::Engine;

/// `KhmerBreakEngine`：`fEndWordSet` 去掉 COENG（U+17D2，它把后一个辅音接成下标）；
/// `fBeginWordSet` 为 U+1780..U+17B3；Chromium 补丁把 `KHMER_ROOT_COMBINE_THRESHOLD`
/// 改为 10、`KHMER_PREFIX_COMBINE_THRESHOLD` 改为 5；`KHMER_MIN_WORD_SPAN` 为 4。
/// 词典 `offset-0x1780`。
pub(super) static ENGINE: Engine = Engine {
    name: "高棉文",
    script: Script::Khmer,
    data: include_bytes!("../../data/khmer/khmerdict.txt.zlib"),
    data_limit: 512 * 1024,
    transform_offset: 0x1780,
    min_chars: 4,
    root_combine: 10,
    prefix_combine: 5,
    ends_word: |c| c != '\u{17d2}',
    begins_word: |c| matches!(c, '\u{1780}'..='\u{17b3}'),
    thai_suffixes: false,
    words: OnceLock::new(),
};

#[cfg(test)]
mod tests {
    use super::super::dictbe::{self, tests::words};
    use super::*;

    #[test]
    fn matches_chromium_dictionary() {
        dictbe::tests::assert_dictionary_sha256(
            &ENGINE,
            "d06150c5e27b1852f89198de7e84f5b71fb9250f0735acd6d0526f343226bed5",
        );
        assert!(ENGINE.contains("ភាសា"));
    }

    /// 下列切分均为 Chromium 的 `Intl.v8BreakIterator`（line）实测结果。
    #[test]
    fn follows_icu_khmer_break_engine() {
        // 精简词表收录「ភាសាខ្មែរ」，整体不断。
        assert_eq!(
            words("សិស្សរៀនភាសាខ្មែរនៅសាលារៀនរៀងរាល់ថ្ងៃ"),
            [
                "សិស្ស",
                "រៀន",
                "ភាសាខ្មែរ",
                "នៅ",
                "សាលា",
                "រៀន",
                "រៀង",
                "រាល់",
                "ថ្ងៃ"
            ]
        );
        // 阈值放宽后，非词并入前面不超过 10 个字符的词（「ទៅដើរ」「នៅសួន」）。
        assert_eq!(
            words("ថ្ងៃនេះអាកាសធាតុល្អណាស់យើងទៅដើរលេងនៅសួនច្បារ"),
            [
                "ថ្ងៃ",
                "នេះ",
                "អាកាស",
                "ធាតុ",
                "ល្អ",
                "ណាស់",
                "យើង",
                "ទៅដើរ",
                "លេង",
                "នៅសួន",
                "ច្បារ"
            ]
        );
    }

    #[test]
    fn incremental_resegmentation_matches_full_division() {
        dictbe::tests::assert_incremental_resegmentation("ភាសាខ្មែរគឺជាភាសាផ្លូវការ ភាសាខ្មែរ");
    }
}
