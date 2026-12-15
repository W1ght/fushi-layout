//! 泰文词典断行：ICU4C `ThaiBreakEngine` 的参数，词表为 Chromium 所带 ICU 的 thaidict
//! （见 data/thai）。切分算法与泰文独有的后缀处理见 `dictbe.rs`。
//!
//! 移植自 ICU dictbe.cpp，版权与许可见 data/thai/LICENSE。
use std::sync::OnceLock;

use icu_properties::Script;

use super::dictbe::Engine;

/// `ThaiBreakEngine`：`fEndWordSet` 去掉 MAI HAN-AKAT（U+0E31）与前置元音 U+0E40..U+0E44；
/// `fBeginWordSet` 为辅音 U+0E01..U+0E2E 与前置元音；`fSuffixSet` 为 ฯ、ๆ；阈值均为 3。
/// `THAI_MIN_WORD_SPAN` 为 4，但按码点前移后判 `>= rangeEnd`，所以至少 5 个字符才切。
/// 词典 `offset-0x0e00`。
pub(super) static ENGINE: Engine = Engine {
    name: "泰文",
    script: Script::Thai,
    data: include_bytes!("../../data/thai/thaidict.txt.zlib"),
    data_limit: 1024 * 1024,
    transform_offset: 0x0e00,
    min_chars: 5,
    root_combine: 3,
    prefix_combine: 3,
    ends_word: |c| !matches!(c, '\u{0e31}' | '\u{0e40}'..='\u{0e44}'),
    begins_word: |c| matches!(c, '\u{0e01}'..='\u{0e2e}' | '\u{0e40}'..='\u{0e44}'),
    thai_suffixes: true,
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
            "3166abde40c0f44ab91c28f5ce96d7d1472cb7882e1c0bda0a72f8f69dba4274",
        );
        assert!(ENGINE.contains("ภาษา"));
    }

    /// 下列切分均为 Chromium 的 `Intl.v8BreakIterator`（line）实测结果。
    #[test]
    fn follows_icu_thai_break_engine() {
        assert_eq!(
            words("วันนี้อากาศดีมากเราจึงไปเดินเล่นที่สวนสาธารณะ"),
            [
                "วัน",
                "นี้",
                "อากาศ",
                "ดี",
                "มาก",
                "เรา",
                "จึง",
                "ไป",
                "เดิน",
                "เล่น",
                "ที่",
                "สวน",
                "สาธารณะ"
            ]
        );
        // ๆ、ฯ 在后面不起词时并入前一个词。
        assert_eq!(words("เด็กๆชอบกินขนม"), ["เด็กๆ", "ชอบ", "กิน", "ขนม"]);
        assert_eq!(words("หวานฯลฯ"), ["หวาน", "ฯลฯ"]);
        // 不足五个字符的段不切。
        assert_eq!(words("ภาษา"), ["ภาษา"]);
    }

    /// Chromium `width: 0` 实测：整段切成「ฟัง|ออ|กอ」，行首在「ออ」时剩下四个字符不再断开。
    #[test]
    fn line_start_restarts_the_dictionary_range() {
        assert_eq!(words("ฟังออกอ"), ["ฟัง", "ออ", "กอ"]);
        assert_eq!(
            dictbe::tests::words_after_line_start("ฟังออกอ", "ออกอ"),
            ["ฟัง", "ออกอ"]
        );
    }

    #[test]
    fn incremental_resegmentation_matches_full_division() {
        dictbe::tests::assert_incremental_resegmentation(
            "ภาษาไทยเป็นภาษาที่มีวรรณยุกต์ฯลฯ เด็กๆ ไปโรงเรียน",
        );
    }
}
