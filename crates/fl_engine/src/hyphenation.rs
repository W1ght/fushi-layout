//! `hyphens: auto` 自动断字，逐步对齐 Chromium（Blink）在 Windows / Linux / ChromeOS 上的实现。
//!
//! ## 数据来源与许可
//!
//! Blink 在这些平台上用 `HyphenationMinikin`，词典是 Chromium 组件 `hyphen-data` 里的
//! `hyph-<locale>.hyb`：Android minikin 的二进制格式，由 Android `external/hyphenation-patterns`
//! （即 TeX `hyph-utf8` 的 Liang 断字模式）编译而来。为了和参考端逐点一致，本模块**直接读取同一批
//! `.hyb` 文件**，不在仓库里复制任何断字模式：调用方用 `--hyphen-data <目录>` 指向参考端 Chromium
//! 自带的 `hyphen-data` 目录（Chrome for Testing / chrome-headless-shell 安装目录里就有）。
//! 词典文件各自的许可（多数为 MIT / LPPL / 自定义宽松许可）随数据一起由 Chromium 分发；本仓库
//! 只包含读取格式的 GPL-3.0 代码，不分发词典，因此不产生许可兼容问题。
//!
//! ## 算法（逐项对应 Blink 源码）
//!
//! - `.hyb` 解析与 `hyphenate()`：`third_party/blink/renderer/platform/text/hyphenation/hyphenator_aosp.{h,cc}`
//!   （Android minikin，Apache-2.0；此处为按其公开格式的独立实现）。`MIN_PREFIX = 2`、`MIN_SUFFIX = 3`、
//!   `MAX_HYPHENATED_SIZE = 64`（UTF-16 码元）。
//! - 词首尾修剪、`LastHyphenLocation` / `HyphenLocations`：`hyphenation_minikin.cc`。
//! - 最短词长 5、前缀 ≥ 2、后缀 ≥ 2、英语以外允许断开首字母大写的词：`hyphenation.{h,cc}`。
//! - 语言回退表 `MapLocale`：`hyphenation_minikin.cc` 的 `locale_fallback_data`。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// minikin `.hyb` 中 `Hyphenator` 的编译期常量（`hyphenator_aosp.h`）。
const MIN_PREFIX: usize = 2;
const MIN_SUFFIX: usize = 3;
const MAX_HYPHENATED_SIZE: usize = 64;

/// Blink `Hyphenation` 的默认限制（`hyphenation.h`）。
const BLINK_MIN_PREFIX: usize = 2;
const BLINK_MIN_SUFFIX: usize = 2;
const BLINK_MIN_WORD: usize = 5;

/// 一个已加载的 `.hyb` 断字词典。
#[derive(Debug, Clone)]
pub struct HybDictionary {
    data: Vec<u8>,
}

impl HybDictionary {
    /// 解析 `.hyb` 字节（只做边界校验，表结构按 minikin `Header` 读取）。
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        let dict = Self { data };
        let header_len = 6 * 4;
        if dict.data.len() < header_len {
            return Err("hyb 文件过短".to_owned());
        }
        let file_size = dict.u32_at(20).ok_or("hyb 头损坏")? as usize;
        if file_size > dict.data.len() {
            return Err(format!(
                "hyb 声明长度 {file_size} 超过实际 {}",
                dict.data.len()
            ));
        }
        for off in [8usize, 12, 16] {
            let table = dict.u32_at(off).ok_or("hyb 头损坏")? as usize;
            if table >= dict.data.len() {
                return Err("hyb 表偏移越界".to_owned());
            }
        }
        Ok(dict)
    }

    fn u32_at(&self, off: usize) -> Option<u32> {
        let b = self.data.get(off..off + 4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn alphabet_offset(&self) -> usize {
        self.u32_at(8).unwrap_or(0) as usize
    }

    fn trie_offset(&self) -> usize {
        self.u32_at(12).unwrap_or(0) as usize
    }

    fn pattern_offset(&self) -> usize {
        self.u32_at(16).unwrap_or(0) as usize
    }

    /// minikin `alphabetLookup`：把 UTF-16 词映射成字母表码，首尾各加一个 0（词边界）。
    /// 任一码元不在字母表里返回 `None`（整词不用模式断字）。
    fn alphabet_lookup(&self, word: &[u16]) -> Option<Vec<u16>> {
        let base = self.alphabet_offset();
        let version = self.u32_at(base)?;
        let mut codes: Vec<u16> = Vec::with_capacity(word.len() + 2);
        codes.push(0);
        match version {
            0 => {
                let min_cp = self.u32_at(base + 4)?;
                let max_cp = self.u32_at(base + 8)?;
                for &c in word {
                    let c32 = u32::from(c);
                    if c32 < min_cp || c32 >= max_cp {
                        return None;
                    }
                    let code = *self.data.get(base + 12 + (c32 - min_cp) as usize)?;
                    if code == 0 {
                        return None;
                    }
                    codes.push(u16::from(code));
                }
            }
            1 => {
                let n = self.u32_at(base + 4)? as usize;
                let entries_base = base + 8;
                for &c in word {
                    let key = u32::from(c) << 11;
                    // lower_bound
                    let (mut lo, mut hi) = (0usize, n);
                    while lo < hi {
                        let mid = (lo + hi) / 2;
                        if self.u32_at(entries_base + mid * 4)? < key {
                            lo = mid + 1;
                        } else {
                            hi = mid;
                        }
                    }
                    if lo == n {
                        return None;
                    }
                    let entry = self.u32_at(entries_base + lo * 4)?;
                    if entry >> 11 != u32::from(c) {
                        return None;
                    }
                    codes.push((entry & 0x7ff) as u16);
                }
            }
            _ => return None,
        }
        codes.push(0);
        Some(codes)
    }

    /// minikin `hyphenateFromCodes`：Liang 模式匹配，结果 `out[i] == 1` 表示可在第 `i` 个码元前断开。
    fn hyphenate_from_codes(&self, codes: &[u16], out: &mut [u8]) -> Option<()> {
        let trie = self.trie_offset();
        let char_mask = self.u32_at(trie + 4)?;
        let link_shift = self.u32_at(trie + 8)?;
        let link_mask = self.u32_at(trie + 12)?;
        let pattern_shift = self.u32_at(trie + 16)?;
        let trie_data = trie + 24;
        let pat = self.pattern_offset();
        let pat_pool = pat + self.u32_at(pat + 8)? as usize;
        let pat_data = pat + 16;

        let len = codes.len();
        let max_offset = len as isize - MIN_SUFFIX as isize - 1;
        for i in 0..len.saturating_sub(1) {
            let mut node: u32 = 0;
            for (j, &c) in codes.iter().enumerate().skip(i) {
                let entry = self.u32_at(trie_data + (node as usize + usize::from(c)) * 4)?;
                if entry & char_mask == u32::from(c) {
                    node = (entry & link_mask) >> link_shift;
                } else {
                    break;
                }
                let pat_ix = self.u32_at(trie_data + node as usize * 4)? >> pattern_shift;
                if pat_ix != 0 {
                    let pe = self.u32_at(pat_data + pat_ix as usize * 4)?;
                    let pat_len = (pe >> 26) as isize;
                    let pat_shift = ((pe >> 20) & 0x3f) as isize;
                    let buf = pat_pool + (pe & 0xfffff) as usize;
                    let offset = j as isize + 1 - (pat_len + pat_shift);
                    let start = (MIN_PREFIX as isize - offset).max(0);
                    let end = pat_len.min(max_offset - offset);
                    for k in start..end {
                        let idx = (offset + k) as usize;
                        let v = *self.data.get(buf + k as usize)?;
                        if idx < out.len() && v > out[idx] {
                            out[idx] = v;
                        }
                    }
                }
            }
        }
        for (i, v) in out.iter_mut().enumerate() {
            let in_range = i >= MIN_PREFIX && (i as isize) < max_offset;
            *v = if in_range { *v & 1 } else { 0 };
        }
        Some(())
    }

    /// minikin `Hyphenator::hyphenate`：返回与 `word` 等长的断点标记（1 = 可在该码元前断开）。
    pub fn hyphenate(&self, word: &[u16]) -> Vec<u8> {
        let mut out = vec![0u8; word.len()];
        let padded = word.len() + 2;
        if word.len() >= MIN_PREFIX + MIN_SUFFIX && padded <= MAX_HYPHENATED_SIZE {
            if let Some(codes) = self.alphabet_lookup(word) {
                if self.hyphenate_from_codes(&codes, &mut out).is_some() {
                    return out;
                }
                out.iter_mut().for_each(|v| *v = 0);
            }
        }
        // hyphenateSoft：字母表外的词只在软连字符之后断开。
        for i in 1..word.len() {
            out[i] = u8::from(word[i - 1] == 0x00AD);
        }
        out
    }
}

/// 按语言取词典的注册表。
#[derive(Debug, Clone, Default)]
pub struct HyphenationRegistry {
    /// 小写 locale（`en-us`、`de-1996`、`ru` …）→ 词典。
    dicts: BTreeMap<String, HybDictionary>,
}

/// Blink `locale_fallback_data`：(键, 映射到的 locale, 键与输入完全相同时改用的 locale)。
const LOCALE_FALLBACK: &[(&str, &str, Option<&str>)] = &[
    ("en-as", "en-us", None),
    ("en-gu", "en-us", None),
    ("en-mh", "en-us", None),
    ("en-mp", "en-us", None),
    ("en-pr", "en-us", None),
    ("en-um", "en-us", None),
    ("en-vi", "en-us", None),
    ("en", "en-gb", Some("en-us")),
    ("de", "de-1996", None),
    ("de-li-1901", "de-ch-1901", None),
    ("no", "nb", None),
    ("mn", "mn-cyrl", None),
    ("am", "und-ethi", None),
    ("byn", "und-ethi", None),
    ("gez", "und-ethi", None),
    ("ti", "und-ethi", None),
    ("wal", "und-ethi", None),
    ("und-beng", "bn", None),
    ("und-deva", "hi", None),
    ("und-gujr", "gu", None),
    ("und-guru", "pa", None),
    ("und-knda", "kn", None),
    ("und-mlym", "ml", None),
    ("und-orya", "or", None),
    ("und-taml", "ta", None),
    ("und-telu", "te", None),
    // 自映射项：截断回退在这里停止。
    ("de-1901", "de-1901", None),
    ("de-1996", "de-1996", None),
    ("de-ch-1901", "de-ch-1901", None),
    ("en-gb", "en-gb", None),
    ("en-us", "en-us", None),
    ("mn-cyrl", "mn-cyrl", None),
    ("und-ethi", "und-ethi", None),
];

/// Blink `MapLocale`：查表，查不到就从右侧逐段截掉子标签再查。
fn map_locale(locale: &str) -> String {
    let input = locale.to_ascii_lowercase();
    let mut cur = input.clone();
    loop {
        if let Some(&(key, mapped, exact)) = LOCALE_FALLBACK.iter().find(|(k, _, _)| *k == cur) {
            if let Some(e) = exact {
                if input == key {
                    return e.to_owned();
                }
            }
            return mapped.to_owned();
        }
        match cur.rfind('-') {
            Some(pos) => cur.truncate(pos),
            None => return input,
        }
    }
}

/// 未声明 `lang` 时 Blink 使用默认区域设置（参考端 headless Chromium 为 `en-US`）。
const DEFAULT_LOCALE: &str = "en-us";

impl HyphenationRegistry {
    /// 不含任何词典（不做自动断字）。
    pub fn empty() -> Self {
        Self::default()
    }

    /// 读取目录下全部 `hyph-<locale>.hyb`。
    pub fn from_dir(dir: &Path) -> Result<Self, String> {
        let entries =
            fs::read_dir(dir).map_err(|e| format!("读不到断字词典目录 {}：{e}", dir.display()))?;
        let mut dicts = BTreeMap::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("遍历 {} 失败：{e}", dir.display()))?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let Some(locale) = name
                .strip_prefix("hyph-")
                .and_then(|r| r.strip_suffix(".hyb"))
            else {
                continue;
            };
            let bytes = fs::read(entry.path())
                .map_err(|e| format!("读不到 {}：{e}", entry.path().display()))?;
            let dict = HybDictionary::from_bytes(bytes)
                .map_err(|e| format!("{} 不是合法 hyb：{e}", entry.path().display()))?;
            dicts.insert(locale.to_owned(), dict);
        }
        if dicts.is_empty() {
            return Err(format!("{} 里没有 hyph-*.hyb 词典", dir.display()));
        }
        Ok(Self { dicts })
    }

    /// 直接注册一个词典（单元测试用）。
    pub fn insert(&mut self, locale: &str, dict: HybDictionary) {
        self.dicts.insert(locale.to_ascii_lowercase(), dict);
    }

    /// 按元素生效的 `lang` 取断字器（Blink `LayoutLocale::GetHyphenation`）。
    pub fn for_lang(&self, lang: Option<&str>) -> Option<Hyphenator<'_>> {
        let locale = lang.unwrap_or(DEFAULT_LOCALE).replace('_', "-");
        let mapped = map_locale(&locale);
        // 映射结果与输入不同则递归（Blink 委托给映射后 locale 的 LayoutLocale）。
        let key = if mapped != locale.to_ascii_lowercase() {
            map_locale(&mapped)
        } else {
            mapped
        };
        let dict = self.dicts.get(&key)?;
        Some(Hyphenator {
            dict,
            hyphenate_capitalized: !key.starts_with("en"),
        })
    }
}

/// 绑定到单个词典的断字器。
#[derive(Debug, Clone, Copy)]
pub struct Hyphenator<'a> {
    dict: &'a HybDictionary,
    hyphenate_capitalized: bool,
}

fn should_skip_leading(c: char) -> bool {
    // Blink：TreatAsSpace，或 UAX #14 行断类 OP / QU。
    matches!(c, ' ' | '\t' | '\n' | '\u{00A0}') || is_line_break_open_or_quote(c)
}

fn is_line_break_open_or_quote(c: char) -> bool {
    use icu_properties::{maps, LineBreak};
    let lb = maps::line_break().get(c);
    lb == LineBreak::OpenPunctuation || lb == LineBreak::Quotation
}

fn should_skip_trailing(c: char) -> bool {
    // Blink：通用类别 Zs / P* / Cc。
    use icu_properties::{maps, GeneralCategory, GeneralCategoryGroup};
    let gc = maps::general_category().get(c);
    gc == GeneralCategory::SpaceSeparator
        || gc == GeneralCategory::Control
        || GeneralCategoryGroup::Punctuation.contains(gc)
}

impl Hyphenator<'_> {
    /// Blink `ShouldHyphenateWord`：长度 ≥ 5（UTF-16），英语不断首字母大写的词。
    fn should_hyphenate_word(&self, word: &[u16], first: char) -> bool {
        if word.len() < BLINK_MIN_WORD {
            return false;
        }
        if !self.hyphenate_capitalized && first.is_uppercase() {
            return false;
        }
        true
    }

    /// Blink `HyphenationMinikin::HyphenLocations`：返回 `text` 内所有可断点的 **UTF-8 字节偏移**
    /// （升序）。`text` 应为两个断行机会之间的一个「词」（可带前后标点）。
    pub fn hyphen_locations(&self, text: &str) -> Vec<usize> {
        // WordToHyphenate：跳过前导空白 / 开括号 / 引号与尾随空白 / 标点 / 控制符。
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut begin = 0usize;
        while begin < chars.len() && should_skip_leading(chars[begin].1) {
            begin += 1;
        }
        let mut end = chars.len();
        while end > begin && should_skip_trailing(chars[end - 1].1) {
            end -= 1;
        }
        if begin >= end {
            return Vec::new();
        }
        let word_chars = &chars[begin..end];
        let mut utf16: Vec<u16> = Vec::new();
        // UTF-16 码元下标 → UTF-8 字节偏移（相对 text）。
        let mut unit_to_byte: Vec<usize> = Vec::new();
        for &(b, c) in word_chars {
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf).iter() {
                utf16.push(*u);
                unit_to_byte.push(b);
            }
        }
        if !self.should_hyphenate_word(&utf16, word_chars[0].1) {
            return Vec::new();
        }
        let result = self.dict.hyphenate(&utf16);
        let mut out: Vec<usize> = Vec::new();
        let upper = utf16.len().saturating_sub(BLINK_MIN_SUFFIX);
        for (i, &v) in result.iter().enumerate() {
            if i >= BLINK_MIN_PREFIX && i <= upper && v != 0 {
                // 只接受落在字符边界上的断点（代理对中间不可能是断点）。
                if i == 0 || unit_to_byte[i] != unit_to_byte[i - 1] {
                    out.push(unit_to_byte[i]);
                }
            }
        }
        out
    }
}
