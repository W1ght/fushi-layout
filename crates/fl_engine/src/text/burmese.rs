//! 缅文词典断行：ICU4C `BurmeseBreakEngine` 的参数，词表为 Chromium 所带 ICU 的 burmesedict
//! （见 data/burmese）。Chromium 用 `patches/lstm.patch` 去掉了缅文与泰文的 LSTM 模型，
//! 两者都走词典。切分算法见 `dictbe.rs`。
//!
//! 移植自 ICU dictbe.cpp，版权与许可见 data/burmese/LICENSE。
use std::sync::OnceLock;

use icu_properties::Script;

use super::dictbe::Engine;

/// `BurmeseBreakEngine`：`fEndWordSet` 即整个词典段字符集；`fBeginWordSet` 为辅音与
/// 独立元音 U+1000..U+102A；阈值均为 3，`BURMESE_MIN_WORD_SPAN` 为 4。词典 `offset-0x1000`。
pub(super) static ENGINE: Engine = Engine {
    name: "缅文",
    script: Script::Myanmar,
    data: include_bytes!("../../data/burmese/burmesedict.txt.zlib"),
    data_limit: 2 * 1024 * 1024,
    transform_offset: 0x1000,
    min_chars: 4,
    root_combine: 3,
    prefix_combine: 3,
    ends_word: |_| true,
    begins_word: |c| matches!(c, '\u{1000}'..='\u{102a}'),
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
            "61d8abc3d9102b2f9bf0c9f44db0d7ab89b18172d8cd26832e4c83174bd8673b",
        );
        assert!(ENGINE.contains("မြန်မာ"));
    }

    /// 下列切分均为 Chromium 的 `Intl.v8BreakIterator`（line）实测结果。
    #[test]
    fn follows_icu_burmese_break_engine() {
        assert_eq!(
            words("ကျောင်းသားတွေစာကြည့်တိုက်မှာစာဖတ်ကြတယ်"),
            ["ကျောင်းသား", "တွေ", "စာကြည့်တိုက်", "မှာစာ", "ဖတ်", "ကြ", "တယ်"]
        );
    }

    /// Chromium `width: 0` 实测：整段切成「အ|ရူ|န」，行首在「ရူ」时剩下三个字符不再断开。
    #[test]
    fn line_start_restarts_the_dictionary_range() {
        assert_eq!(words("အရူန"), ["အ", "ရူ", "န"]);
        assert_eq!(
            dictbe::tests::words_after_line_start("အရူန", "ရူန"),
            ["အ", "ရူန"]
        );
    }

    #[test]
    fn incremental_resegmentation_matches_full_division() {
        dictbe::tests::assert_incremental_resegmentation(
            "မြန်မာစာသည်မြန်မာနိုင်ငံ၏ရုံးသုံးဘာသာစကားဖြစ်သည် မြန်မာစာ",
        );
    }
}
