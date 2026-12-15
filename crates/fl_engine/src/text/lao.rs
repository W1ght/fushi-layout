//! 老挝文词典断行：ICU4C `LaoBreakEngine` 的参数，词表用 Chromium 保留的 ICU 69-1 精简版
//! （见 data/lao）。切分算法见 `dictbe.rs`。
//!
//! 移植自 ICU dictbe.cpp，版权与许可见 data/lao/LICENSE。
use std::sync::OnceLock;

use icu_properties::Script;

use super::dictbe::Engine;

/// `LaoBreakEngine`：`fEndWordSet` 去掉前置元音 U+0EC0..U+0EC4；`fBeginWordSet` 为基本辅音、
/// 双字辅音与前置元音；阈值均为 3，`LAO_MIN_WORD_SPAN` 为 4。词典 `offset-0x0e80`。
pub(super) static ENGINE: Engine = Engine {
    name: "老挝文",
    script: Script::Lao,
    data: include_bytes!("../../data/lao/laodict.txt.zlib"),
    data_limit: 512 * 1024,
    transform_offset: 0x0e80,
    min_chars: 4,
    root_combine: 3,
    prefix_combine: 3,
    ends_word: |c| !matches!(c, '\u{0ec0}'..='\u{0ec4}'),
    begins_word: |c| matches!(c, '\u{0e81}'..='\u{0eae}' | '\u{0edc}'..='\u{0edd}' | '\u{0ec0}'..='\u{0ec4}'),
    thai_suffixes: false,
    words: OnceLock::new(),
};

#[cfg(test)]
mod tests {
    use super::super::dictbe::{self, tests::words};
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn matches_chromium_dictionary() {
        dictbe::tests::assert_dictionary_sha256(
            &ENGINE,
            "d2c4f10b0e80abaa59ef7dcdac0d1adedb785e2f4f40f4f7ff79f87e36bb55f2",
        );
        assert!(ENGINE.contains("ການ"));
        assert!(!ENGINE.contains("ການຕັດ"));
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
        dictbe::dictionary_breaks(text, &mut breaks);
        let start = text.find("ຮຕູ").unwrap();
        assert!(breaks.contains(&start) && breaks.contains(&(start + "ຮ".len())));
        dictbe::resegment_from(text, start, &mut breaks);
        assert!(breaks.contains(&start));
        assert!(!breaks.contains(&(start + "ຮ".len())));
    }

    #[test]
    fn incremental_resegmentation_matches_full_division() {
        dictbe::tests::assert_incremental_resegmentation(
            "ດັ່ງນັ້ນການຕັດແຖວຄັ້ງດາລາຮຸ້ນກດູຊັງຮຕູສລະ ຄັ້ງດາລາການຕັດ",
        );
    }
}
