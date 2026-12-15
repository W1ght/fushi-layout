//! CSS Counter Styles 3：`@counter-style` 规则、`symbols()` 匿名样式与全部预定义计数器样式。
//! https://drafts.csswg.org/css-counter-styles-3/
//!
//! 生成算法按规范实现；规范没有规定、或 Chrome 158 与规范不同的地方（范围、长度上限、回退）
//! 按对照用例里观察到的 Chrome 行为补足，并在相应位置写明：
//! - 六种基本 system（cyclic / fixed / symbolic / alphabetic / numeric / additive，§3.1）；
//! - 复杂 system（§6.1、§7）：中文简繁正式 / 非正式、韩文谚文正式、韩文汉字正式 / 非正式、
//!   亚美尼亚文大小写、埃塞俄比亚数字、希伯来文，Chrome 把它们的范围扩到规范之外；
//! - `range` 越界或算法无表示时走 `fallback`，回退链成环时改用 decimal；
//! - `negative` 只对 symbolic / alphabetic / numeric / additive 与复杂 system 生效；
//! - `pad` 按字素簇计长（含负号前后缀），超过 120 直接回退；
//! - `extends` 逐项继承未声明的描述符，成环或引用不存在的样式时视为 `extends decimal`。
//!
//! 预定义样式按规范 §6–§7 的 `@counter-style` 定义建立，与作者规则走同一条解析与解析链。
//! 名字规则：预定义名字 ASCII 大小写不敏感（解析时转小写），其余名字区分大小写；
//! decimal、disc、square、circle、disclosure-open、disclosure-closed 不可被作者覆盖。

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use unicode_segmentation::UnicodeSegmentation;

/// 表示长度上限：Chrome 在表示超过 120 个符号（或 pad 超过 120）时放弃，视为无表示、走回退。
const LENGTH_LIMIT: usize = 120;

/// `system` 描述符（解析后的 `extends` 在 [`CounterStyleMap`] 中被替换成被继承样式的 system）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum System {
    Cyclic,
    /// `fixed <integer>?`：首个符号对应的值，缺省为 1。
    Fixed(i32),
    Symbolic,
    Alphabetic,
    Numeric,
    Additive,
    Extends(String),
    Hebrew,
    SimpChineseInformal,
    SimpChineseFormal,
    TradChineseInformal,
    TradChineseFormal,
    KoreanHangulFormal,
    KoreanHanjaInformal,
    KoreanHanjaFormal,
    LowerArmenian,
    UpperArmenian,
    EthiopicNumeric,
}

/// `speak-as` 描述符。只影响无障碍文本（[`CounterStyleMap::text_alternative`]），不影响绘制。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeakAs {
    Auto,
    Bullets,
    Numbers,
    Words,
    /// 引用另一个计数器样式的读法；不存在时按 `auto`。
    Reference(String),
}

/// 一条 `@counter-style` 规则的描述符；`None` 表示未声明（`extends` 时从被继承样式取值）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CounterStyleRule {
    pub name: String,
    pub system: Option<System>,
    pub symbols: Option<Vec<String>>,
    pub additive_symbols: Option<Vec<(u32, String)>>,
    /// (负号前缀, 负号后缀)。
    pub negative: Option<(String, String)>,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    /// `Some(空)` 表示 `range: auto`。
    pub range: Option<Vec<(i32, i32)>>,
    /// (最小长度, 补位符号)。
    pub pad: Option<(usize, String)>,
    pub fallback: Option<String>,
    pub speak_as: Option<SpeakAs>,
}

/// 解析完 `extends` 之后的计数器样式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterStyle {
    pub name: String,
    pub system: System,
    pub symbols: Vec<String>,
    /// additive system 的权重，与 `symbols` 一一对应。
    pub weights: Vec<u32>,
    pub negative: (String, String),
    pub prefix: String,
    pub suffix: String,
    /// 空表示 `auto`（按 system 取默认范围）。
    pub range: Vec<(i32, i32)>,
    pub pad: (usize, String),
    pub fallback: String,
    pub speak_as: SpeakAs,
}

/// 不可被 `@counter-style` 覆盖的名字（CSS Counter Styles 3 §3）。
const RESERVED: [&str; 7] = [
    "decimal",
    "disc",
    "square",
    "circle",
    "disclosure-open",
    "disclosure-closed",
    "none",
];

/// 预定义计数器样式名（用于大小写归一）。
const PREDEFINED: &[&str] = &[
    "decimal",
    "decimal-leading-zero",
    "arabic-indic",
    "armenian",
    "upper-armenian",
    "lower-armenian",
    "bengali",
    "cambodian",
    "khmer",
    "cjk-decimal",
    "devanagari",
    "georgian",
    "gujarati",
    "gurmukhi",
    "hebrew",
    "kannada",
    "lao",
    "malayalam",
    "mongolian",
    "myanmar",
    "oriya",
    "persian",
    "lower-roman",
    "upper-roman",
    "tamil",
    "telugu",
    "thai",
    "tibetan",
    "lower-alpha",
    "lower-latin",
    "upper-alpha",
    "upper-latin",
    "lower-greek",
    "hiragana",
    "hiragana-iroha",
    "katakana",
    "katakana-iroha",
    "disc",
    "circle",
    "square",
    "disclosure-open",
    "disclosure-closed",
    "cjk-earthly-branch",
    "cjk-heavenly-stem",
    "japanese-informal",
    "japanese-formal",
    "korean-hangul-formal",
    "korean-hanja-informal",
    "korean-hanja-formal",
    "simp-chinese-informal",
    "simp-chinese-formal",
    "trad-chinese-informal",
    "trad-chinese-formal",
    "cjk-ideographic",
    "ethiopic-numeric",
];

/// `<counter-style-name>` 归一：预定义名字 ASCII 大小写不敏感，转小写；其余保持原样。
pub fn normalize_name(name: &str) -> Cow<'_, str> {
    let name = name.trim();
    let lower = name.to_ascii_lowercase();
    if PREDEFINED.contains(&lower.as_str()) {
        Cow::Owned(lower)
    } else {
        Cow::Borrowed(name)
    }
}

/// 只把 disc / circle / square / disclosure-* 本身当作「预定义符号标记」（Blink
/// `IsPredefinedSymbolMarker`）：列表标记按图形绘制，不经文字整形。
pub fn is_symbol_marker(name: &str) -> bool {
    matches!(
        name,
        "disc" | "circle" | "square" | "disclosure-open" | "disclosure-closed"
    )
}

// ---------------------------------------------------------------------------
// 描述符解析
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Str(String),
    Ident(String),
    Int(i64),
    Comma,
}

/// 把描述符值切成 token：字符串（含 CSS 转义）、标识符（含转义）、整数与逗号。
/// 描述符里不接受函数（Blink 不支持图片符号），遇到函数整条描述符无效。
fn tokenize(value: &str) -> Option<Vec<Tok>> {
    let chars: Vec<char> = value.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == ',' {
            out.push(Tok::Comma);
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            let mut s = String::new();
            i += 1;
            loop {
                let ch = *chars.get(i)?;
                i += 1;
                if ch == c {
                    break;
                }
                if ch == '\n' {
                    return None;
                }
                if ch == '\\' {
                    i = escape(&chars, i, &mut s)?;
                } else {
                    s.push(ch);
                }
            }
            out.push(Tok::Str(s));
            continue;
        }
        if c.is_ascii_digit()
            || ((c == '-' || c == '+') && chars.get(i + 1).is_some_and(char::is_ascii_digit))
        {
            let start = i;
            i += 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            // 只接受整数；小数或带单位的数值使描述符无效。
            if i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '.' || chars[i] == '%')
            {
                return None;
            }
            let text: String = chars[start..i].iter().collect();
            out.push(Tok::Int(text.parse().ok()?));
            continue;
        }
        // 标识符或函数
        let mut s = String::new();
        while i < chars.len() {
            let ch = chars[i];
            if ch == '\\' {
                i = escape(&chars, i + 1, &mut s)?;
                continue;
            }
            if ch.is_whitespace() || matches!(ch, ',' | '"' | '\'' | '(' | ')') {
                break;
            }
            s.push(ch);
            i += 1;
        }
        if s.is_empty() {
            return None;
        }
        if chars.get(i) == Some(&'(') {
            return None;
        }
        out.push(Tok::Ident(s));
    }
    Some(out)
}

/// CSS Syntax §4.3.7：`\` 之后的转义，返回下一个读取位置。
fn escape(chars: &[char], mut i: usize, out: &mut String) -> Option<usize> {
    let first = *chars.get(i)?;
    if first == '\n' {
        return Some(i + 1);
    }
    if first.is_ascii_hexdigit() {
        let mut code = 0u32;
        let mut n = 0;
        while n < 6 && chars.get(i).is_some_and(char::is_ascii_hexdigit) {
            code = code * 16 + chars[i].to_digit(16)?;
            i += 1;
            n += 1;
        }
        if chars.get(i).is_some_and(|c| c.is_whitespace()) {
            i += 1;
        }
        out.push(
            char::from_u32(code)
                .filter(|&c| c != '\0')
                .unwrap_or('\u{fffd}'),
        );
        return Some(i);
    }
    out.push(first);
    Some(i + 1)
}

/// `<symbol>`：字符串或标识符（Blink 不支持图片符号）。
fn symbol(tok: &Tok) -> Option<String> {
    match tok {
        Tok::Str(s) => Some(s.clone()),
        Tok::Ident(s) => Some(s.clone()),
        _ => None,
    }
}

fn is_css_wide(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
    )
}

/// 检查 `<custom-ident>` 的基本形状（不能以数字开头，不能是 CSS 全局关键字）。
pub fn is_custom_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let second = chars.next();
    let starts_ok = match first {
        '-' => second.is_some_and(|c| !c.is_ascii_digit()),
        c => !c.is_ascii_digit() && c != '+' && c != '.',
    };
    starts_ok
        && !is_css_wide(name)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii())
}

/// `<counter-style-name>`：标识符，不能是 `none`。
fn counter_name(tok: &Tok) -> Option<String> {
    match tok {
        Tok::Ident(s) if is_custom_ident(s) && !s.eq_ignore_ascii_case("none") => {
            Some(normalize_name(s).into_owned())
        }
        _ => None,
    }
}

impl CounterStyleRule {
    /// 由 `@counter-style <name>` 的名字与已拆分的描述符建立规则；名字非法时返回 `None`。
    /// 描述符值非法时忽略该描述符（与普通声明一致），最后整体按 [`Self::is_valid`] 校验。
    pub fn parse(name: &str, descriptors: &[(String, String)]) -> Option<CounterStyleRule> {
        let name = name.trim();
        if !is_custom_ident(name) || RESERVED.iter().any(|r| r.eq_ignore_ascii_case(name)) {
            return None;
        }
        let mut rule = CounterStyleRule {
            name: normalize_name(name).into_owned(),
            ..Default::default()
        };
        for (key, value) in descriptors {
            rule.apply(&key.to_ascii_lowercase(), value);
        }
        rule.is_valid().then_some(rule)
    }

    fn apply(&mut self, key: &str, value: &str) {
        let Some(toks) = tokenize(value) else {
            return;
        };
        match key {
            "system" => {
                if let Some(v) = parse_system(&toks) {
                    self.system = Some(v);
                }
            }
            "symbols" => {
                let list: Option<Vec<String>> = toks.iter().map(symbol).collect();
                if let Some(list) = list.filter(|l| !l.is_empty()) {
                    self.symbols = Some(list);
                }
            }
            "additive-symbols" => {
                if let Some(list) = parse_additive(&toks) {
                    self.additive_symbols = Some(list);
                }
            }
            "negative" => match toks.as_slice() {
                [a] => {
                    if let Some(a) = symbol(a) {
                        self.negative = Some((a, String::new()));
                    }
                }
                [a, b] => {
                    if let (Some(a), Some(b)) = (symbol(a), symbol(b)) {
                        self.negative = Some((a, b));
                    }
                }
                _ => {}
            },
            "prefix" | "suffix" => {
                if let [t] = toks.as_slice() {
                    if let Some(s) = symbol(t) {
                        if key == "prefix" {
                            self.prefix = Some(s);
                        } else {
                            self.suffix = Some(s);
                        }
                    }
                }
            }
            "range" => {
                if let Some(r) = parse_range(&toks) {
                    self.range = Some(r);
                }
            }
            "pad" => {
                // `<integer [0,∞]> && <symbol>`，两者顺序任意。
                let pad = match toks.as_slice() {
                    [Tok::Int(n), s] | [s, Tok::Int(n)] if *n >= 0 => {
                        symbol(s).map(|s| (usize::try_from(*n).unwrap_or(usize::MAX), s))
                    }
                    _ => None,
                };
                if pad.is_some() {
                    self.pad = pad;
                }
            }
            "fallback" => {
                if let [t] = toks.as_slice() {
                    if let Some(n) = counter_name(t) {
                        self.fallback = Some(n);
                    }
                }
            }
            "speak-as" => {
                if let [Tok::Ident(s)] = toks.as_slice() {
                    self.speak_as = Some(match s.to_ascii_lowercase().as_str() {
                        "auto" => SpeakAs::Auto,
                        "bullets" => SpeakAs::Bullets,
                        "numbers" => SpeakAs::Numbers,
                        "words" => SpeakAs::Words,
                        // spell-out 未实现，Blink 同样不接受。
                        "spell-out" => return,
                        _ if is_custom_ident(s) && !s.eq_ignore_ascii_case("none") => {
                            SpeakAs::Reference(normalize_name(s).into_owned())
                        }
                        _ => return,
                    });
                }
            }
            _ => {}
        }
    }

    /// Blink `StyleRuleCounterStyle::HasValidSymbols`：符号数量须满足 system 要求。
    pub fn is_valid(&self) -> bool {
        let symbols = self.symbols.as_ref().map_or(0, Vec::len);
        let additive = self.additive_symbols.as_ref().map_or(0, Vec::len);
        match self.system.as_ref().unwrap_or(&System::Symbolic) {
            System::Cyclic | System::Fixed(_) | System::Symbolic => symbols >= 1,
            System::Alphabetic | System::Numeric => symbols >= 2,
            System::Additive => additive >= 1,
            System::Extends(_) => self.symbols.is_none() && self.additive_symbols.is_none(),
            _ => true,
        }
    }
}

fn parse_system(toks: &[Tok]) -> Option<System> {
    let ident = |t: &Tok| match t {
        Tok::Ident(s) => Some(s.to_ascii_lowercase()),
        _ => None,
    };
    match toks {
        [t] => Some(match ident(t)?.as_str() {
            "cyclic" => System::Cyclic,
            "fixed" => System::Fixed(1),
            "symbolic" => System::Symbolic,
            "alphabetic" => System::Alphabetic,
            "numeric" => System::Numeric,
            "additive" => System::Additive,
            _ => return None,
        }),
        [a, Tok::Int(n)] if ident(a)? == "fixed" => Some(System::Fixed(i32::try_from(*n).ok()?)),
        [a, b] if ident(a)? == "extends" => {
            let name = counter_name(b)?;
            Some(System::Extends(name))
        }
        _ => None,
    }
}

fn parse_additive(toks: &[Tok]) -> Option<Vec<(u32, String)>> {
    let mut out: Vec<(u32, String)> = Vec::new();
    for group in toks.split(|t| *t == Tok::Comma) {
        let (w, s) = match group {
            [Tok::Int(w), s] | [s, Tok::Int(w)] => (*w, symbol(s)?),
            _ => return None,
        };
        let w = u32::try_from(w).ok()?;
        // 权重必须严格递减（规范 §3.1.2）。
        if out.last().is_some_and(|(last, _)| w >= *last) {
            return None;
        }
        out.push((w, s));
    }
    (!out.is_empty()).then_some(out)
}

fn parse_range(toks: &[Tok]) -> Option<Vec<(i32, i32)>> {
    if let [Tok::Ident(s)] = toks {
        return s.eq_ignore_ascii_case("auto").then(Vec::new);
    }
    let mut out = Vec::new();
    for group in toks.split(|t| *t == Tok::Comma) {
        let bound = |t: &Tok, low: bool| match t {
            Tok::Int(n) => {
                i32::try_from(*n)
                    .ok()
                    .or(Some(if *n < 0 { i32::MIN } else { i32::MAX }))
            }
            Tok::Ident(s) if s.eq_ignore_ascii_case("infinite") => {
                Some(if low { i32::MIN } else { i32::MAX })
            }
            _ => None,
        };
        let [a, b] = group else {
            return None;
        };
        let (lo, hi) = (bound(a, true)?, bound(b, false)?);
        if lo > hi {
            return None;
        }
        out.push((lo, hi));
    }
    (!out.is_empty()).then_some(out)
}

// ---------------------------------------------------------------------------
// 预定义样式（CSS Counter Styles 3 §6–§7）
// ---------------------------------------------------------------------------

fn rule(name: &str, system: System) -> CounterStyleRule {
    CounterStyleRule {
        name: name.into(),
        system: Some(system),
        ..Default::default()
    }
}

fn chars_of(s: &str) -> Vec<String> {
    s.chars().map(String::from).collect()
}

/// 从某个码位起连续的十个数字。
fn digits_from(zero: u32) -> Vec<String> {
    (0..10)
        .filter_map(|d| char::from_u32(zero + d).map(String::from))
        .collect()
}

fn numeric(name: &str, symbols: Vec<String>) -> CounterStyleRule {
    CounterStyleRule {
        symbols: Some(symbols),
        ..rule(name, System::Numeric)
    }
}

fn alphabetic(name: &str, symbols: &str) -> CounterStyleRule {
    CounterStyleRule {
        symbols: Some(chars_of(symbols)),
        ..rule(name, System::Alphabetic)
    }
}

fn additive(name: &str, pairs: &[(u32, &str)]) -> CounterStyleRule {
    CounterStyleRule {
        additive_symbols: Some(pairs.iter().map(|&(w, s)| (w, s.to_owned())).collect()),
        ..rule(name, System::Additive)
    }
}

fn with(mut r: CounterStyleRule, f: impl FnOnce(&mut CounterStyleRule)) -> CounterStyleRule {
    f(&mut r);
    r
}

const IDEOGRAPHIC_COMMA: &str = "\u{3001}";

/// 中文与韩文复杂样式的公共描述符：fallback cjk-decimal，range 取 auto。
/// 规范把范围定为 -9999..9999；Chrome 对这些样式不限范围（实测 10000 仍按万进写出），这里同样
/// 取 auto，见 [`longhand`]。日文两种是普通 additive，仍限 -9999..9999。
fn cjk(name: &str, system: System, negative: &str, suffix: &str) -> CounterStyleRule {
    CounterStyleRule {
        range: Some(Vec::new()),
        negative: Some((negative.into(), String::new())),
        suffix: Some(suffix.into()),
        fallback: Some("cjk-decimal".into()),
        ..rule(name, system)
    }
}

fn japanese(
    name: &str,
    digits: [&str; 10],
    thousand: &str,
    hundred: &str,
    ten: &str,
    one_prefix: bool,
) -> CounterStyleRule {
    // 规范 §7.1.2：千、百、十位各自带位记号；非正式体的 1000/100/10 省略「一」。
    let mut pairs: Vec<(u32, String)> = Vec::new();
    for (unit, marker) in [(1000u32, thousand), (100, hundred), (10, ten)] {
        for d in (1..=9u32).rev() {
            let digit = if d == 1 && !one_prefix {
                ""
            } else {
                digits[d as usize]
            };
            pairs.push((unit * d, format!("{digit}{marker}")));
        }
    }
    for d in (0..=9u32).rev() {
        pairs.push((d, digits[d as usize].to_owned()));
    }
    CounterStyleRule {
        additive_symbols: Some(pairs),
        range: Some(vec![(-9999, 9999)]),
        negative: Some(("\u{30DE}\u{30A4}\u{30CA}\u{30B9}".into(), String::new())),
        suffix: Some(IDEOGRAPHIC_COMMA.into()),
        fallback: Some("cjk-decimal".into()),
        ..rule(name, System::Additive)
    }
}

fn predefined_rules() -> Vec<CounterStyleRule> {
    let mut v = vec![
        numeric("decimal", chars_of("0123456789")),
        with(
            rule("decimal-leading-zero", System::Extends("decimal".into())),
            |r| {
                r.pad = Some((2, "0".into()));
            },
        ),
        numeric("arabic-indic", digits_from(0x0660)),
        numeric("bengali", digits_from(0x09E6)),
        numeric("cambodian", digits_from(0x17E0)),
        numeric("khmer", digits_from(0x17E0)),
        with(
            numeric("cjk-decimal", chars_of("〇一二三四五六七八九")),
            |r| {
                r.range = Some(vec![(0, i32::MAX)]);
                r.suffix = Some(IDEOGRAPHIC_COMMA.into());
            },
        ),
        numeric("devanagari", digits_from(0x0966)),
        numeric("gujarati", digits_from(0x0AE6)),
        numeric("gurmukhi", digits_from(0x0A66)),
        numeric("kannada", digits_from(0x0CE6)),
        numeric("lao", digits_from(0x0ED0)),
        numeric("malayalam", digits_from(0x0D66)),
        numeric("mongolian", digits_from(0x1810)),
        numeric("myanmar", digits_from(0x1040)),
        numeric("oriya", digits_from(0x0B66)),
        numeric("persian", digits_from(0x06F0)),
        numeric("tamil", digits_from(0x0BE6)),
        numeric("telugu", digits_from(0x0C66)),
        numeric("thai", digits_from(0x0E50)),
        numeric("tibetan", digits_from(0x0F20)),
        rule("hebrew", System::Hebrew),
        rule("armenian", System::UpperArmenian),
        rule("upper-armenian", System::UpperArmenian),
        rule("lower-armenian", System::LowerArmenian),
        with(
            additive(
                "georgian",
                &[
                    (10000, "ჵ"),
                    (9000, "ჰ"),
                    (8000, "ჯ"),
                    (7000, "ჴ"),
                    (6000, "ხ"),
                    (5000, "ჭ"),
                    (4000, "წ"),
                    (3000, "ძ"),
                    (2000, "ც"),
                    (1000, "ჩ"),
                    (900, "შ"),
                    (800, "ყ"),
                    (700, "ღ"),
                    (600, "ქ"),
                    (500, "ფ"),
                    (400, "ჳ"),
                    (300, "ტ"),
                    (200, "ს"),
                    (100, "რ"),
                    (90, "ჟ"),
                    (80, "პ"),
                    (70, "ო"),
                    (60, "ჲ"),
                    (50, "ნ"),
                    (40, "მ"),
                    (30, "ლ"),
                    (20, "კ"),
                    (10, "ი"),
                    (9, "თ"),
                    (8, "ჱ"),
                    (7, "ზ"),
                    (6, "ვ"),
                    (5, "ე"),
                    (4, "დ"),
                    (3, "გ"),
                    (2, "ბ"),
                    (1, "ა"),
                ],
            ),
            |r| r.range = Some(vec![(1, 19999)]),
        ),
        with(
            additive(
                "upper-roman",
                &[
                    (1000, "M"),
                    (900, "CM"),
                    (500, "D"),
                    (400, "CD"),
                    (100, "C"),
                    (90, "XC"),
                    (50, "L"),
                    (40, "XL"),
                    (10, "X"),
                    (9, "IX"),
                    (5, "V"),
                    (4, "IV"),
                    (1, "I"),
                ],
            ),
            |r| r.range = Some(vec![(1, 3999)]),
        ),
        with(
            additive(
                "lower-roman",
                &[
                    (1000, "m"),
                    (900, "cm"),
                    (500, "d"),
                    (400, "cd"),
                    (100, "c"),
                    (90, "xc"),
                    (50, "l"),
                    (40, "xl"),
                    (10, "x"),
                    (9, "ix"),
                    (5, "v"),
                    (4, "iv"),
                    (1, "i"),
                ],
            ),
            |r| r.range = Some(vec![(1, 3999)]),
        ),
        alphabetic("lower-alpha", "abcdefghijklmnopqrstuvwxyz"),
        alphabetic("lower-latin", "abcdefghijklmnopqrstuvwxyz"),
        alphabetic("upper-alpha", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        alphabetic("upper-latin", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
        // lower-greek 跳过词尾 ς，共 24 个符号。
        alphabetic("lower-greek", "αβγδεζηθικλμνξοπρστυφχψω"),
    ];
    for (name, symbols) in [
        (
            "hiragana",
            "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわをん",
        ),
        (
            "hiragana-iroha",
            "いろはにほへとちりぬるをわかよたれそつねならむうゐのおくやまけふこえてあさきゆめみしゑひもせす",
        ),
        (
            "katakana",
            "アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヲン",
        ),
        (
            "katakana-iroha",
            "イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス",
        ),
    ] {
        v.push(with(alphabetic(name, symbols), |r| {
            r.suffix = Some(IDEOGRAPHIC_COMMA.into());
        }));
    }
    for (name, symbol) in [
        ("disc", "\u{2022}"),
        ("circle", "\u{25E6}"),
        ("square", "\u{25AA}"),
        ("disclosure-open", "\u{25BE}"),
        ("disclosure-closed", "\u{25B8}"),
    ] {
        v.push(CounterStyleRule {
            symbols: Some(vec![symbol.into()]),
            suffix: Some(" ".into()),
            ..rule(name, System::Cyclic)
        });
    }
    for (name, symbols) in [
        ("cjk-earthly-branch", "子丑寅卯辰巳午未申酉戌亥"),
        ("cjk-heavenly-stem", "甲乙丙丁戊己庚辛壬癸"),
    ] {
        v.push(CounterStyleRule {
            symbols: Some(chars_of(symbols)),
            suffix: Some(IDEOGRAPHIC_COMMA.into()),
            fallback: Some("cjk-decimal".into()),
            ..rule(name, System::Fixed(1))
        });
    }
    let ja_informal = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    let ja_formal = ["零", "壱", "弐", "参", "四", "伍", "六", "七", "八", "九"];
    v.push(japanese(
        "japanese-informal",
        ja_informal,
        "千",
        "百",
        "十",
        false,
    ));
    v.push(japanese(
        "japanese-formal",
        ja_formal,
        "阡",
        "百",
        "拾",
        true,
    ));
    // 韩文：负号「마이너스 」（含尾随空格），后缀 ", "。
    let ko_neg = "\u{B9C8}\u{C774}\u{B108}\u{C2A4} ";
    v.push(cjk(
        "korean-hangul-formal",
        System::KoreanHangulFormal,
        ko_neg,
        ", ",
    ));
    v.push(cjk(
        "korean-hanja-informal",
        System::KoreanHanjaInformal,
        ko_neg,
        ", ",
    ));
    v.push(cjk(
        "korean-hanja-formal",
        System::KoreanHanjaFormal,
        ko_neg,
        ", ",
    ));
    v.push(cjk(
        "simp-chinese-informal",
        System::SimpChineseInformal,
        "\u{8D1F}",
        IDEOGRAPHIC_COMMA,
    ));
    v.push(cjk(
        "simp-chinese-formal",
        System::SimpChineseFormal,
        "\u{8D1F}",
        IDEOGRAPHIC_COMMA,
    ));
    v.push(cjk(
        "trad-chinese-informal",
        System::TradChineseInformal,
        "\u{8CA0}",
        IDEOGRAPHIC_COMMA,
    ));
    v.push(cjk(
        "trad-chinese-formal",
        System::TradChineseFormal,
        "\u{8CA0}",
        IDEOGRAPHIC_COMMA,
    ));
    // §7.1.4：cjk-ideographic 与 trad-chinese-informal 相同。
    v.push(rule(
        "cjk-ideographic",
        System::Extends("trad-chinese-informal".into()),
    ));
    v.push(CounterStyleRule {
        suffix: Some("/ ".into()),
        ..rule("ethiopic-numeric", System::EthiopicNumeric)
    });
    v
}

// ---------------------------------------------------------------------------
// 解析 extends 与样式表
// ---------------------------------------------------------------------------

/// 名字 → 已解析计数器样式。作者规则覆盖同名预定义样式（保留名除外）。
#[derive(Debug, Clone)]
pub struct CounterStyleMap {
    styles: BTreeMap<String, CounterStyle>,
}

fn base_style(rule: &CounterStyleRule) -> CounterStyle {
    let (symbols, weights) = match &rule.additive_symbols {
        Some(list) if rule.system == Some(System::Additive) => (
            list.iter().map(|(_, s)| s.clone()).collect(),
            list.iter().map(|(w, _)| *w).collect(),
        ),
        _ => (rule.symbols.clone().unwrap_or_default(), Vec::new()),
    };
    CounterStyle {
        name: rule.name.clone(),
        system: rule.system.clone().unwrap_or(System::Symbolic),
        symbols,
        weights,
        negative: rule
            .negative
            .clone()
            .unwrap_or_else(|| ("-".into(), String::new())),
        prefix: rule.prefix.clone().unwrap_or_default(),
        suffix: rule.suffix.clone().unwrap_or_else(|| ". ".into()),
        range: rule.range.clone().unwrap_or_default(),
        pad: rule.pad.clone().unwrap_or((0, String::new())),
        fallback: rule.fallback.clone().unwrap_or_else(|| "decimal".into()),
        speak_as: rule.speak_as.clone().unwrap_or(SpeakAs::Auto),
    }
}

/// Blink `CounterStyle::ResolveExtends`：system 与符号整体取自被继承样式，其余描述符仅在未声明时继承。
fn inherit(rule: &CounterStyleRule, parent: &CounterStyle) -> CounterStyle {
    let mut s = base_style(rule);
    s.system = parent.system.clone();
    s.symbols = parent.symbols.clone();
    s.weights = parent.weights.clone();
    if rule.fallback.is_none() {
        s.fallback = parent.fallback.clone();
    }
    if rule.negative.is_none() {
        s.negative = parent.negative.clone();
    }
    if rule.pad.is_none() {
        s.pad = parent.pad.clone();
    }
    if rule.range.is_none() {
        s.range = parent.range.clone();
    }
    if rule.prefix.is_none() {
        s.prefix = parent.prefix.clone();
    }
    if rule.suffix.is_none() {
        s.suffix = parent.suffix.clone();
    }
    if rule.speak_as.is_none() {
        s.speak_as = parent.speak_as.clone();
    }
    s
}

fn build(rules: &BTreeMap<String, CounterStyleRule>) -> BTreeMap<String, CounterStyle> {
    let mut out: BTreeMap<String, CounterStyle> = BTreeMap::new();
    for name in rules.keys() {
        resolve(name, rules, &mut out);
    }
    out
}

fn extends_of(rule: &CounterStyleRule) -> Option<&str> {
    match &rule.system {
        Some(System::Extends(p)) => Some(p.as_str()),
        _ => None,
    }
}

/// 沿 `extends` 链走，能回到自身即处于环上（Blink `ResolveExtendsFor`）。
/// 只是通向环、自身不在环上的样式照常继承它的目标。
fn in_extends_cycle(name: &str, rules: &BTreeMap<String, CounterStyleRule>) -> bool {
    let mut seen: Vec<&str> = vec![name];
    let mut cur = rules.get(name).and_then(extends_of);
    while let Some(next) = cur {
        if next == name {
            return true;
        }
        if seen.contains(&next) {
            return false;
        }
        seen.push(next);
        cur = rules.get(next).and_then(extends_of);
    }
    false
}

fn resolve(
    name: &str,
    rules: &BTreeMap<String, CounterStyleRule>,
    out: &mut BTreeMap<String, CounterStyle>,
) {
    if out.contains_key(name) {
        return;
    }
    let Some(rule) = rules.get(name) else {
        return;
    };
    let Some(parent) = extends_of(rule) else {
        out.insert(name.to_owned(), base_style(rule));
        return;
    };
    // 成环或指向不存在的样式时按 `extends decimal` 处理。
    let target = if in_extends_cycle(name, rules) || !rules.contains_key(parent) {
        "decimal"
    } else {
        parent
    };
    resolve(target, rules, out);
    if let Some(p) = out.get(target).cloned() {
        out.insert(name.to_owned(), inherit(rule, &p));
    }
}

fn predefined_map() -> &'static BTreeMap<String, CounterStyle> {
    static MAP: OnceLock<BTreeMap<String, CounterStyle>> = OnceLock::new();
    MAP.get_or_init(|| {
        let rules: BTreeMap<String, CounterStyleRule> = predefined_rules()
            .into_iter()
            .map(|r| (r.name.clone(), r))
            .collect();
        build(&rules)
    })
}

impl Default for CounterStyleMap {
    fn default() -> Self {
        Self::predefined()
    }
}

impl CounterStyleMap {
    /// 只含预定义样式。
    pub fn predefined() -> Self {
        CounterStyleMap {
            styles: predefined_map().clone(),
        }
    }

    /// 预定义样式加上作者 `@counter-style` 规则（按出现顺序，后者覆盖同名前者）。
    pub fn with_rules<'a>(author: impl IntoIterator<Item = &'a CounterStyleRule>) -> Self {
        let mut rules: BTreeMap<String, CounterStyleRule> = predefined_rules()
            .into_iter()
            .map(|r| (r.name.clone(), r))
            .collect();
        let mut any = false;
        for r in author {
            if RESERVED.contains(&r.name.as_str()) {
                continue;
            }
            rules.insert(r.name.clone(), r.clone());
            any = true;
        }
        if !any {
            return Self::predefined();
        }
        CounterStyleMap {
            styles: build(&rules),
        }
    }

    /// 按名字取样式；`symbols(...)` 现场建立匿名样式；未知名字按 decimal（CSS Counter Styles 3 §3）。
    pub fn get(&self, name: &str) -> Cow<'_, CounterStyle> {
        let trimmed = name.trim();
        if let Some(anon) = anonymous(trimmed) {
            return Cow::Owned(anon);
        }
        let key = normalize_name(trimmed);
        match self.styles.get(key.as_ref()) {
            Some(s) => Cow::Borrowed(s),
            None => Cow::Borrowed(&self.styles["decimal"]),
        }
    }

    /// 名字是否对应已定义的样式（`symbols()` 视为已定义）。
    pub fn contains(&self, name: &str) -> bool {
        anonymous(name.trim()).is_some() || self.styles.contains_key(normalize_name(name).as_ref())
    }

    /// 计数器表示（不含 prefix / suffix），含 negative、pad 与 fallback（`counter()` / `counters()` 用）。
    pub fn representation(&self, name: &str, value: i32) -> String {
        let style = self.get(name);
        self.generate(&style, value, &mut Vec::new())
    }

    /// 列表标记文字：(prefix + 表示, suffix)。
    pub fn marker_text(&self, name: &str, value: i32) -> (String, String) {
        let style = self.get(name);
        let repr = self.generate(&style, value, &mut Vec::new());
        (format!("{}{repr}", style.prefix), style.suffix.clone())
    }

    /// Blink `GenerateRepresentation` + `GenerateFallbackRepresentation`。
    fn generate(&self, style: &CounterStyle, value: i32, visited: &mut Vec<String>) -> String {
        if style.pad.0 <= LENGTH_LIMIT {
            if let Some(initial) = initial_representation(style, value) {
                let negative = needs_negative_sign(&style.system, value);
                let mut len = initial.graphemes(true).count();
                if negative {
                    len += style.negative.0.graphemes(true).count();
                    len += style.negative.1.graphemes(true).count();
                }
                let mut out = String::new();
                if negative {
                    out.push_str(&style.negative.0);
                }
                for _ in len..style.pad.0 {
                    out.push_str(&style.pad.1);
                }
                out.push_str(&initial);
                if negative {
                    out.push_str(&style.negative.1);
                }
                return out;
            }
        }
        // 回退链再次遇到同一样式时改用 decimal（Blink `is_in_fallback_`）。
        if visited.contains(&style.name) {
            let decimal = &self.styles["decimal"];
            return self.generate(decimal, value, &mut vec![decimal.name.clone()]);
        }
        visited.push(style.name.clone());
        let fallback = self.get(&style.fallback);
        self.generate(&fallback, value, visited)
    }

    /// 计数器的无障碍文本（Blink `GenerateTextAlternative`，按 `speak-as`）。
    pub fn text_alternative(&self, name: &str, value: i32) -> String {
        let style = self.get(name);
        let speak = self.effective_speak_as(&style, &mut Vec::new());
        let text = self.alternative_body(&style, value, &mut Vec::new());
        if speak == SpeakAs::Bullets {
            return format!("{text} ");
        }
        format!("{}{text}{}", style.prefix, style.suffix)
    }

    fn effective_speak_as(&self, style: &CounterStyle, seen: &mut Vec<String>) -> SpeakAs {
        match &style.speak_as {
            SpeakAs::Reference(name) if self.contains(name) && !seen.contains(name) => {
                seen.push(name.clone());
                let target = self.get(name);
                self.effective_speak_as(&target, seen)
            }
            SpeakAs::Bullets => SpeakAs::Bullets,
            SpeakAs::Numbers => SpeakAs::Numbers,
            SpeakAs::Words => SpeakAs::Words,
            _ => match style.system {
                System::Cyclic => SpeakAs::Bullets,
                System::Alphabetic => SpeakAs::Words,
                _ => SpeakAs::Numbers,
            },
        }
    }

    fn alternative_body(&self, style: &CounterStyle, value: i32, seen: &mut Vec<String>) -> String {
        if let SpeakAs::Reference(name) = &style.speak_as {
            if self.contains(name) && !seen.contains(name) {
                seen.push(name.clone());
                let target = self.get(name);
                return self.alternative_body(&target, value, seen);
            }
        }
        match self.effective_speak_as(style, &mut Vec::new()) {
            SpeakAs::Numbers => self.representation("decimal", value),
            SpeakAs::Bullets if !is_symbol_marker(&style.name) => {
                self.representation("disc", value)
            }
            _ => self.generate(style, value, &mut Vec::new()),
        }
    }
}

/// `symbols( <symbols-type>? [ <string> | <image> ]+ )`（CSS Counter Styles 3 §6.1）。
/// 匿名样式的 suffix 固定为一个空格，fallback 为 decimal；alphabetic / numeric 至少两个符号。
/// Blink 不接受 `<image>` 符号，同样只接受字符串。
pub fn anonymous(value: &str) -> Option<CounterStyle> {
    let lower = value.get(..8)?.to_ascii_lowercase();
    if lower != "symbols(" || !value.ends_with(')') {
        return None;
    }
    let toks = tokenize(&value[8..value.len() - 1])?;
    let (system, rest) = match toks.first()? {
        Tok::Ident(s) => (
            match s.to_ascii_lowercase().as_str() {
                "cyclic" => System::Cyclic,
                "numeric" => System::Numeric,
                "alphabetic" => System::Alphabetic,
                "symbolic" => System::Symbolic,
                "fixed" => System::Fixed(1),
                _ => return None,
            },
            &toks[1..],
        ),
        _ => (System::Symbolic, &toks[..]),
    };
    let symbols: Vec<String> = rest
        .iter()
        .map(|t| match t {
            Tok::Str(s) => Some(s.clone()),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let min = if matches!(system, System::Alphabetic | System::Numeric) {
        2
    } else {
        1
    };
    if symbols.len() < min {
        return None;
    }
    let rule = CounterStyleRule {
        name: String::new(),
        system: Some(system),
        symbols: Some(symbols),
        suffix: Some(" ".into()),
        ..Default::default()
    };
    Some(base_style(&rule))
}

// ---------------------------------------------------------------------------
// 生成算法
// ---------------------------------------------------------------------------

fn range_contains(style: &CounterStyle, value: i32) -> bool {
    if !style.range.is_empty() {
        return style
            .range
            .iter()
            .any(|&(lo, hi)| value >= lo && value <= hi);
    }
    match style.system {
        System::Cyclic
        | System::Numeric
        | System::Fixed(_)
        | System::SimpChineseInformal
        | System::SimpChineseFormal
        | System::TradChineseInformal
        | System::TradChineseFormal
        | System::KoreanHangulFormal
        | System::KoreanHanjaInformal
        | System::KoreanHanjaFormal => true,
        System::Symbolic | System::Alphabetic | System::EthiopicNumeric => value >= 1,
        System::Additive => value >= 0,
        System::Hebrew => (0..=999_999).contains(&value),
        System::LowerArmenian | System::UpperArmenian => (1..=99_999_999).contains(&value),
        System::Extends(_) => false,
    }
}

fn needs_negative_sign(system: &System, value: i32) -> bool {
    value < 0 && !matches!(system, System::Cyclic | System::Fixed(_))
}

fn indexes(style: &CounterStyle, idx: Option<Vec<usize>>) -> Option<String> {
    let idx = idx.filter(|v| !v.is_empty())?;
    Some(idx.iter().map(|&i| style.symbols[i].as_str()).collect())
}

fn initial_representation(style: &CounterStyle, value: i32) -> Option<String> {
    if !range_contains(style, value) {
        return None;
    }
    let abs = value.unsigned_abs();
    let n = style.symbols.len();
    let text = match &style.system {
        System::Cyclic => {
            let n = i64::try_from(n).ok().filter(|&n| n > 0)?;
            let mut v = i64::from(value) % n - 1;
            if v < 0 {
                v += n;
            }
            indexes(style, Some(vec![usize::try_from(v).ok()?]))?
        }
        System::Fixed(first) => {
            let offset = i64::from(value) - i64::from(*first);
            if offset < 0 || offset >= n as i64 {
                return None;
            }
            indexes(style, Some(vec![usize::try_from(offset).ok()?]))?
        }
        System::Numeric => indexes(style, numeric_algorithm(abs, n))?,
        System::Symbolic => indexes(style, symbolic_algorithm(abs, n))?,
        System::Alphabetic => indexes(style, alphabetic_algorithm(abs, n))?,
        System::Additive => indexes(style, additive_algorithm(abs, &style.weights))?,
        System::Hebrew => hebrew(abs)?,
        System::SimpChineseInformal => longhand(abs, &SIMP_CHINESE_INFORMAL),
        System::SimpChineseFormal => longhand(abs, &SIMP_CHINESE_FORMAL),
        System::TradChineseInformal => longhand(abs, &TRAD_CHINESE_INFORMAL),
        System::TradChineseFormal => longhand(abs, &TRAD_CHINESE_FORMAL),
        System::KoreanHangulFormal => longhand(abs, &KOREAN_HANGUL_FORMAL),
        System::KoreanHanjaInformal => longhand(abs, &KOREAN_HANJA_INFORMAL),
        System::KoreanHanjaFormal => longhand(abs, &KOREAN_HANJA_FORMAL),
        System::LowerArmenian => armenian(abs, false)?,
        System::UpperArmenian => armenian(abs, true)?,
        System::EthiopicNumeric => ethiopic(abs)?,
        System::Extends(_) => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn numeric_algorithm(mut value: u32, n: usize) -> Option<Vec<usize>> {
    let base = u32::try_from(n).ok().filter(|&b| b > 1)?;
    if value == 0 {
        return Some(vec![0]);
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push((value % base) as usize);
        value /= base;
    }
    out.reverse();
    Some(out)
}

fn symbolic_algorithm(value: u32, n: usize) -> Option<Vec<usize>> {
    let n32 = u32::try_from(n).ok().filter(|&b| b > 0)?;
    if value == 0 {
        return None;
    }
    let index = ((value - 1) % n32) as usize;
    let reps = u64::from(value).div_ceil(u64::from(n32));
    if reps > LENGTH_LIMIT as u64 {
        return None;
    }
    Some(vec![index; reps as usize])
}

fn alphabetic_algorithm(mut value: u32, n: usize) -> Option<Vec<usize>> {
    let base = u32::try_from(n).ok().filter(|&b| b > 0)?;
    if value == 0 {
        return None;
    }
    let mut out = Vec::new();
    while value > 0 {
        value -= 1;
        out.push((value % base) as usize);
        value /= base;
    }
    out.reverse();
    Some(out)
}

fn additive_algorithm(mut value: u32, weights: &[u32]) -> Option<Vec<usize>> {
    if weights.is_empty() {
        return None;
    }
    if value == 0 {
        return (*weights.last()? == 0).then(|| vec![weights.len() - 1]);
    }
    let mut out = Vec::new();
    for (i, &w) in weights.iter().enumerate() {
        if value == 0 || w == 0 {
            break;
        }
        let reps = (value / w) as usize;
        if reps > 0 {
            if out.len() + reps > LENGTH_LIMIT {
                return None;
            }
            out.extend(std::iter::repeat_n(i, reps));
        }
        value %= w;
    }
    (value == 0).then_some(out)
}

// ---------------------------------------------------------------------------
// 复杂 system（CSS Counter Styles 3 §7）
// ---------------------------------------------------------------------------

/// 中文与韩文的长写数字：CSS Counter Styles 3 §7.1.2 / §7.1.3 各样式给出的数字 0–9、位记号（十 / 百 / 千）与写法规则。
///
/// 规范只定义到 ±9999；Chrome 不限 range，把更大的数按万进分组，组后写组记号
/// （10^4、10^8），这里按同样的行为扩展。输入至多 2^31，不会到 10^12。
struct Longhand {
    digits: [char; 10],
    /// 十、百、千位的位记号。
    units: [char; 3],
    /// 10^4、10^8 的组记号。
    groups: [char; 2],
    korean: bool,
    informal: bool,
}

const fn chinese_longhand(
    digits: [char; 10],
    units: [char; 3],
    groups: [char; 2],
    informal: bool,
) -> Longhand {
    Longhand {
        digits,
        units,
        groups,
        korean: false,
        informal,
    }
}

const fn korean_longhand(
    digits: [char; 10],
    units: [char; 3],
    groups: [char; 2],
    informal: bool,
) -> Longhand {
    Longhand {
        digits,
        units,
        groups,
        korean: true,
        informal,
    }
}

const SIMP_CHINESE_INFORMAL: Longhand = chinese_longhand(
    ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'],
    ['十', '百', '千'],
    ['万', '亿'],
    true,
);
const SIMP_CHINESE_FORMAL: Longhand = chinese_longhand(
    ['零', '壹', '贰', '叁', '肆', '伍', '陆', '柒', '捌', '玖'],
    ['拾', '佰', '仟'],
    ['万', '亿'],
    false,
);
const TRAD_CHINESE_INFORMAL: Longhand = chinese_longhand(
    ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'],
    ['十', '百', '千'],
    ['萬', '億'],
    true,
);
const TRAD_CHINESE_FORMAL: Longhand = chinese_longhand(
    ['零', '壹', '貳', '參', '肆', '伍', '陸', '柒', '捌', '玖'],
    ['拾', '佰', '仟'],
    ['萬', '億'],
    false,
);
const KOREAN_HANGUL_FORMAL: Longhand = korean_longhand(
    ['영', '일', '이', '삼', '사', '오', '육', '칠', '팔', '구'],
    ['십', '백', '천'],
    ['만', '억'],
    false,
);
const KOREAN_HANJA_INFORMAL: Longhand = korean_longhand(
    ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'],
    ['十', '百', '千'],
    ['萬', '億'],
    true,
);
const KOREAN_HANJA_FORMAL: Longhand = korean_longhand(
    ['零', '壹', '貳', '參', '四', '五', '六', '七', '八', '九'],
    ['拾', '百', '仟'],
    ['萬', '億'],
    false,
);

/// 长写数字的中间记号：先按规范写出带位记号的数字串，再按语言处理零。
#[derive(Clone, Copy, PartialEq, Eq)]
enum LonghandPart {
    Digit(u32),
    Zero,
    /// 十 / 百 / 千（下标 0–2）。
    Unit(usize),
    /// 10^4 / 10^8（下标 0–1）。
    Group(usize),
}

/// CSS Counter Styles 3 §7.1.3（中文）与 §7.1.2（韩文）的长写算法，按万进分组扩展到 10^4 以上：
/// 1. 0 写作该样式的零；
/// 2. 每个非零数字后写位记号（个位没有），非最低组之后写组记号；
/// 3. 非正式中文：组值在 10–19 时省去十位的「一」，只留「十」；非正式韩文：后面跟位记号或
///    组记号的「一」都省去；
/// 4. 中文：组内末尾的零不写，其余连续的零并成一个，结尾的零去掉；韩文：零一律不写，组记号后
///    加一个空格（结尾的空格去掉）。
///
/// 以下两点是 Chrome 在规范范围之外的行为，按行为复现：非最高组若整组为零只记一个零；中文非
/// 最低组若后三位全是零（如 `1000`），组记号后再补一个零（于是 `10001234` 写作「一千万零一千…」）。
fn longhand(value: u32, style: &Longhand) -> String {
    if value == 0 {
        return style.digits[0].to_string();
    }
    let mut groups = Vec::new();
    let mut rest = value;
    while rest > 0 {
        groups.push(rest % 10_000);
        rest /= 10_000;
    }
    let top = groups.len() - 1;
    let mut parts: Vec<LonghandPart> = Vec::new();
    for k in (0..=top).rev() {
        let g = groups[k];
        if g == 0 {
            parts.push(LonghandPart::Zero);
            continue;
        }
        let digit_at = |p: u32| (g / 10u32.pow(p)) % 10;
        // 最高组从首个非零数字写起，其余组四位都写（前导零按零处理）。
        let highest = if k == top { g.ilog10() } else { 3 };
        let lowest = (0..=3).find(|&p| digit_at(p) != 0).unwrap_or(0);
        for p in (0..=highest).rev() {
            let d = digit_at(p);
            if d == 0 {
                if style.korean || p > lowest {
                    parts.push(LonghandPart::Zero);
                }
                continue;
            }
            let has_marker = p > 0 || k > 0;
            let omit = style.informal
                && if style.korean {
                    d == 1 && has_marker
                } else {
                    p == 1 && (10..20).contains(&g)
                };
            if !omit {
                parts.push(LonghandPart::Digit(d));
            }
            if p > 0 {
                parts.push(LonghandPart::Unit(p as usize - 1));
            }
        }
        if k > 0 {
            parts.push(LonghandPart::Group(k - 1));
            if !style.korean && g % 1000 == 0 {
                parts.push(LonghandPart::Zero);
            }
        }
    }
    let mut out = String::new();
    let mut prev = None;
    for &part in &parts {
        match part {
            LonghandPart::Digit(d) => out.push(style.digits[d as usize]),
            LonghandPart::Unit(u) => out.push(style.units[u]),
            LonghandPart::Group(g) => {
                out.push(style.groups[g]);
                if style.korean {
                    out.push(' ');
                }
            }
            LonghandPart::Zero => {
                if !style.korean && prev != Some(LonghandPart::Zero) {
                    out.push(style.digits[0]);
                }
            }
        }
        prev = Some(part);
    }
    if style.korean {
        if out.ends_with(' ') {
            out.pop();
        }
    } else if prev == Some(LonghandPart::Zero) {
        out.pop();
    }
    out
}

/// 规范 §3.1.6 的 additive 算法，用于下面几张按规范 `additive-symbols` 写出的表。
fn additive_from(mut value: u32, table: &[(u32, &str)], out: &mut String) {
    for &(weight, symbol) in table {
        while value >= weight {
            out.push_str(symbol);
            value -= weight;
        }
    }
}

/// CSS Counter Styles 3 §6.1 `hebrew` 的 `additive-symbols` 中 1–999 的部分（15–19 规范单列，
/// 使 15、16 写作 9+6、9+7）。
const HEBREW_BELOW_1000: [(u32, &str); 27] = [
    (400, "\u{05EA}"),
    (300, "\u{05E9}"),
    (200, "\u{05E8}"),
    (100, "\u{05E7}"),
    (90, "\u{05E6}"),
    (80, "\u{05E4}"),
    (70, "\u{05E2}"),
    (60, "\u{05E1}"),
    (50, "\u{05E0}"),
    (40, "\u{05DE}"),
    (30, "\u{05DC}"),
    (20, "\u{05DB}"),
    (19, "\u{05D9}\u{05D8}"),
    (18, "\u{05D9}\u{05D7}"),
    (17, "\u{05D9}\u{05D6}"),
    (16, "\u{05D8}\u{05D6}"),
    (15, "\u{05D8}\u{05D5}"),
    (10, "\u{05D9}"),
    (9, "\u{05D8}"),
    (8, "\u{05D7}"),
    (7, "\u{05D6}"),
    (6, "\u{05D5}"),
    (5, "\u{05D4}"),
    (4, "\u{05D3}"),
    (3, "\u{05D2}"),
    (2, "\u{05D1}"),
    (1, "\u{05D0}"),
];

/// 希伯来数字。规范按 additive 定义到 10999；Chrome 的范围是 0–999999：0 写作「אפס」，
/// 1000 以上写作「千位部分 + 格雷什 U+05F3 + 余下部分」，两部分都用 1–999 的写法。
fn hebrew(number: u32) -> Option<String> {
    if number > 999_999 {
        return None;
    }
    if number == 0 {
        return Some("\u{05D0}\u{05E4}\u{05E1}".into());
    }
    let mut out = String::new();
    if number >= 1000 {
        additive_from(number / 1000, &HEBREW_BELOW_1000, &mut out);
        out.push('\u{05F3}');
    }
    additive_from(number % 1000, &HEBREW_BELOW_1000, &mut out);
    Some(out)
}

/// CSS Counter Styles 3 §6.1 `upper-armenian` 的 `additive-symbols`：千、百、十、个位各九个字母，
/// 依次是 U+054C–U+0554、U+0543–U+054B、U+053A–U+0542、U+0531–U+0539（`lower-armenian` 各加 0x30）。
fn armenian_below_10000(number: u32, upper: bool, combining: Option<char>, out: &mut String) {
    let case = if upper { 0 } else { 0x30 };
    for (scale, first) in [(1000, 0x054C), (100, 0x0543), (10, 0x053A), (1, 0x0531)] {
        let d = (number / scale) % 10;
        if d != 0 {
            out.push(char::from_u32(first + case + d - 1).unwrap_or('\u{fffd}'));
            if let Some(mark) = combining {
                out.push(mark);
            }
        }
    }
}

/// 亚美尼亚数字。规范到 9999；Chrome 到 99999999：万以上的部分同样写法，每个字母后加
/// U+0302 组合抑扬符表示乘一万。
fn armenian(number: u32, upper: bool) -> Option<String> {
    if number == 0 || number > 99_999_999 {
        return None;
    }
    let mut out = String::new();
    armenian_below_10000(number / 10_000, upper, Some('\u{0302}'), &mut out);
    armenian_below_10000(number % 10_000, upper, None, &mut out);
    Some(out)
}

/// CSS Counter Styles 3 §7.2 `ethiopic-numeric` 的算法：
/// 1. 1 写作 ፩；
/// 2. 从低位起两位一组，组号从 0 起；
/// 3. 组值为 0、或最高组的值为 1、或奇数组的值为 1 时，去掉这组的数字（组仍保留）；
/// 4. 剩下的十位、个位换成 U+1372–U+137A、U+1369–U+1371；
/// 5. 奇数组（原值非 0）后加 ፻（U+137B），除 0 号外的偶数组后加 ፼（U+137C）；
/// 6. 从高位组到低位组连起来。
fn ethiopic(value: u32) -> Option<String> {
    if value == 0 {
        return None;
    }
    if value == 1 {
        return Some("\u{1369}".into());
    }
    let mut pairs = Vec::new();
    let mut rest = value;
    while rest > 0 {
        pairs.push(rest % 100);
        rest /= 100;
    }
    let top = pairs.len() - 1;
    let mut out = String::new();
    for (index, &pair) in pairs.iter().enumerate().rev() {
        let odd = index % 2 == 1;
        let drop = pair == 0 || (pair == 1 && (index == top || odd));
        if !drop {
            if pair / 10 != 0 {
                out.push(char::from_u32(0x1372 + pair / 10 - 1).unwrap_or('\u{fffd}'));
            }
            if pair % 10 != 0 {
                out.push(char::from_u32(0x1369 + pair % 10 - 1).unwrap_or('\u{fffd}'));
            }
        }
        if odd && pair != 0 {
            out.push('\u{137B}');
        } else if !odd && index != 0 {
            out.push('\u{137C}');
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 复杂 system 的取样：0–120000 全部、按万进分组拼出的边界组合与伪随机大数。
    fn complex_samples() -> Vec<u32> {
        let mut out: Vec<u32> = (0..=120_000).collect();
        let mut group: Vec<u32> = (0..=21).collect();
        for c in [100, 110, 1000, 1010, 1100, 2000] {
            group.extend(c - 1..=c + 1);
        }
        group.push(9999);
        // 最高组不超过 42（输入至多 2^32 - 1）。
        for &a in group.iter().filter(|&&a| a <= 42) {
            for &b in &group {
                for &c in &group {
                    out.push(a * 100_000_000 + b * 10_000 + c);
                }
            }
        }
        let mut x: u32 = 0x2545_f491;
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            out.push(x >> 1);
        }
        out.push(1 << 31);
        out
    }

    /// 复杂 system（中文 / 韩文长写、希伯来、亚美尼亚、埃塞俄比亚）在取样上全部输出的 FNV-1a 64 摘要：
    /// 按规范独立改写前后逐位相同的证据；摘要变了说明这些计数器的输出变了。
    #[test]
    fn complex_systems_output_is_unchanged() {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |s: Option<String>| {
            let bytes = s.map_or_else(|| vec![0xff], String::into_bytes);
            for b in bytes.into_iter().chain([0]) {
                hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for v in complex_samples() {
            for style in [
                &SIMP_CHINESE_INFORMAL,
                &SIMP_CHINESE_FORMAL,
                &TRAD_CHINESE_INFORMAL,
                &TRAD_CHINESE_FORMAL,
                &KOREAN_HANGUL_FORMAL,
                &KOREAN_HANJA_INFORMAL,
                &KOREAN_HANJA_FORMAL,
            ] {
                feed(Some(longhand(v, style)));
            }
            feed(hebrew(v));
            feed(armenian(v, false));
            feed(armenian(v, true));
            feed(ethiopic(v));
        }
        assert_eq!(hash, 0x08aa_2b0d_4646_4388);
    }

    fn rule(name: &str, decls: &[(&str, &str)]) -> CounterStyleRule {
        let d: Vec<(String, String)> = decls
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        CounterStyleRule::parse(name, &d).expect("规则有效")
    }

    #[test]
    fn predefined_representations() {
        let m = CounterStyleMap::predefined();
        assert_eq!(m.representation("decimal", -12), "-12");
        assert_eq!(m.representation("decimal-leading-zero", 7), "07");
        assert_eq!(m.representation("decimal-leading-zero", -7), "-7");
        assert_eq!(m.representation("lower-roman", 1994), "mcmxciv");
        assert_eq!(m.representation("upper-roman", 4000), "4000");
        assert_eq!(m.representation("lower-alpha", 27), "aa");
        assert_eq!(m.representation("upper-alpha", 0), "0");
        assert_eq!(m.representation("lower-greek", 24), "ω");
        assert_eq!(m.representation("cjk-decimal", 2026), "二〇二六");
        assert_eq!(m.representation("hiragana", 3), "う");
        assert_eq!(m.representation("katakana-iroha", 1), "イ");
        assert_eq!(m.marker_text("hiragana", 1).1, "、");
        assert_eq!(m.representation("Lower-Latin", 2), "b");
        assert_eq!(m.representation("no-such-style", 5), "5");
        assert_eq!(m.marker_text("disc", 3), ("•".into(), " ".into()));
        assert_eq!(m.representation("cjk-earthly-branch", 12), "亥");
        assert_eq!(m.representation("cjk-earthly-branch", 13), "一三");
        assert_eq!(m.representation("georgian", 1999), "ჩშჟთ");
        assert_eq!(m.representation("arabic-indic", 42), "٤٢");
    }

    #[test]
    fn chinese_styles() {
        let m = CounterStyleMap::predefined();
        assert_eq!(m.representation("simp-chinese-informal", 0), "零");
        assert_eq!(m.representation("simp-chinese-informal", 10), "十");
        assert_eq!(m.representation("simp-chinese-informal", 11), "十一");
        assert_eq!(m.representation("simp-chinese-informal", 20), "二十");
        assert_eq!(m.representation("simp-chinese-informal", 101), "一百零一");
        assert_eq!(m.representation("simp-chinese-informal", 110), "一百一十");
        assert_eq!(m.representation("simp-chinese-informal", 1001), "一千零一");
        assert_eq!(
            m.representation("simp-chinese-informal", 9999),
            "九千九百九十九"
        );
        assert_eq!(m.representation("simp-chinese-informal", -3), "负三");
        assert_eq!(m.representation("simp-chinese-formal", 12), "壹拾贰");
        assert_eq!(
            m.representation("trad-chinese-formal", 2026),
            "貳仟零貳拾陸"
        );
        assert_eq!(m.representation("cjk-ideographic", 15), "十五");
        // Chrome 不限 range：10000 仍按万进写出（CfT 158 实测 cjk-ideographic 10000 为两字）。
        assert_eq!(m.representation("trad-chinese-informal", 10000), "一萬");
        assert_eq!(m.representation("simp-chinese-informal", -10000), "负一万");
        // 日文两种是 additive，range -9999..9999 之外回退 cjk-decimal。
        assert_eq!(m.representation("japanese-informal", 10000), "一〇〇〇〇");
        assert_eq!(m.marker_text("simp-chinese-informal", 2).1, "、");
    }

    #[test]
    fn japanese_and_korean_styles() {
        let m = CounterStyleMap::predefined();
        assert_eq!(m.representation("japanese-informal", 1111), "千百十一");
        assert_eq!(m.representation("japanese-informal", 2026), "二千二十六");
        assert_eq!(m.representation("japanese-informal", 0), "〇");
        assert_eq!(m.representation("japanese-formal", 1111), "壱阡壱百壱拾壱");
        assert_eq!(m.representation("japanese-formal", -5), "マイナス伍");
        assert_eq!(m.representation("korean-hangul-formal", 11), "일십일");
        assert_eq!(m.representation("korean-hanja-informal", 11), "十一");
        assert_eq!(m.representation("korean-hanja-informal", 111), "百十一");
        assert_eq!(m.representation("korean-hanja-formal", 21), "貳拾壹");
        assert_eq!(m.representation("korean-hangul-formal", -1), "마이너스 일");
        assert_eq!(m.marker_text("korean-hangul-formal", 1).1, ", ");
    }

    #[test]
    fn at_rule_descriptors() {
        let custom = rule(
            "paren",
            &[
                ("system", "numeric"),
                ("symbols", "'0' '1' '2' '3' '4' '5' '6' '7' '8' '9'"),
                ("prefix", "'('"),
                ("suffix", "') '"),
                ("negative", "'[' ']'"),
                ("pad", "3 '0'"),
                ("range", "-50 50, 100 infinite"),
                ("fallback", "upper-roman"),
            ],
        );
        let m = CounterStyleMap::with_rules([&custom]);
        assert_eq!(m.marker_text("paren", 7), ("(007".into(), ") ".into()));
        // 负号的前后缀计入 pad 长度。
        assert_eq!(m.representation("paren", -7), "[7]");
        assert_eq!(m.representation("paren", -45), "[45]");
        assert_eq!(m.representation("paren", 70), "LXX");
        assert_eq!(m.representation("paren", 120), "120");
    }

    #[test]
    fn extends_fallback_and_cycles() {
        let a = rule(
            "a",
            &[("system", "extends lower-alpha"), ("suffix", "'] '")],
        );
        let b = rule("b", &[("system", "extends c")]);
        let c = rule("c", &[("system", "extends b"), ("prefix", "'#'")]);
        let f1 = rule(
            "f1",
            &[
                ("system", "fixed 3"),
                ("symbols", "x y"),
                ("fallback", "f2"),
            ],
        );
        let f2 = rule(
            "f2",
            &[("system", "fixed"), ("symbols", "p"), ("fallback", "f1")],
        );
        let star = rule(
            "star",
            &[
                ("system", "symbolic"),
                ("symbols", "'*' '†'"),
                ("speak-as", "numbers"),
            ],
        );
        let add = rule(
            "add",
            &[
                ("system", "additive"),
                ("additive-symbols", "5 V, 1 I, 0 '∅'"),
            ],
        );
        let m = CounterStyleMap::with_rules([&a, &b, &c, &f1, &f2, &star, &add]);
        assert_eq!(m.marker_text("a", 28), ("ab".into(), "] ".into()));
        // extends 成环：视为 extends decimal。
        assert_eq!(m.marker_text("c", 4), ("#4".into(), ". ".into()));
        assert_eq!(m.marker_text("b", 4), ("4".into(), ". ".into()));
        assert_eq!(m.representation("f1", 4), "y");
        assert_eq!(m.representation("f1", 1), "p");
        // 回退链成环时用 decimal。
        assert_eq!(m.representation("f1", 9), "9");
        assert_eq!(m.representation("star", 3), "**");
        assert_eq!(m.representation("star", 4), "††");
        assert_eq!(m.text_alternative("star", 4), "4. ");
        assert_eq!(m.representation("add", 7), "VII");
        assert_eq!(m.representation("add", 0), "∅");
        assert_eq!(m.text_alternative("disc", 1), "• ");
        // 保留名不能被覆盖。
        assert!(CounterStyleRule::parse("decimal", &[]).is_none());
        // numeric 少于两个符号无效。
        let bad = [
            ("system".to_owned(), "numeric".to_owned()),
            ("symbols".to_owned(), "a".to_owned()),
        ];
        assert!(CounterStyleRule::parse("bad", &bad).is_none());
    }

    #[test]
    fn symbols_function() {
        let m = CounterStyleMap::predefined();
        assert_eq!(
            m.marker_text("symbols(cyclic '*' '+')", 3),
            ("*".into(), " ".into())
        );
        assert_eq!(m.representation("symbols('*')", 3), "***");
        assert_eq!(m.representation("symbols(alphabetic 'a' 'b')", 3), "aa");
        assert_eq!(m.representation("symbols('*')", 0), "0");
        assert!(anonymous("symbols(numeric '0')").is_none());
    }

    #[test]
    fn other_complex_systems() {
        let m = CounterStyleMap::predefined();
        assert_eq!(m.representation("ethiopic-numeric", 100), "\u{137B}");
        assert_eq!(m.representation("upper-armenian", 1), "Ա");
        assert_eq!(m.representation("hebrew", 15), "טו");
    }
}
