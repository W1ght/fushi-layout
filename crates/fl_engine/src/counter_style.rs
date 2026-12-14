//! CSS Counter Styles 3 §6 预定义计数器样式的子集（列表标记与 `counter()` 共用）。
//! https://drafts.csswg.org/css-counter-styles-3/#predefined-counters
//! 对齐 Blink `CounterStyle::GenerateRepresentation`：超出 range 或不支持负数时退回 decimal，
//! 前后缀仍用原样式自己的 suffix。

/// 预定义计数器样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterStyle {
    Decimal,
    DecimalLeadingZero,
    LowerRoman,
    UpperRoman,
    LowerAlpha,
    UpperAlpha,
    LowerGreek,
    CjkDecimal,
    Hiragana,
    Katakana,
    HiraganaIroha,
    KatakanaIroha,
}

const LOWER_ALPHA: &str = "abcdefghijklmnopqrstuvwxyz";
const UPPER_ALPHA: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
// lower-greek 跳过词尾 ς，共 24 个符号。
const LOWER_GREEK: &str = "αβγδεζηθικλμνξοπρστυφχψω";
const CJK_DECIMAL: &str = "〇一二三四五六七八九";
const HIRAGANA: &str =
    "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわをん";
const KATAKANA: &str =
    "アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヲン";
const HIRAGANA_IROHA: &str = "いろはにほへとちりぬるをわかよたれそつねならむうゐのおくやまけふこえてあさきゆめみしゑひもせす";
const KATAKANA_IROHA: &str = "イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス";

const ROMAN_UPPER: [(i32, &str); 13] = [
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
];

impl CounterStyle {
    /// 按 `<counter-style-name>` 解析（ASCII 大小写不敏感）；不认识的名字返回 `None`。
    pub fn parse(name: &str) -> Option<CounterStyle> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "decimal" => CounterStyle::Decimal,
            "decimal-leading-zero" => CounterStyle::DecimalLeadingZero,
            "lower-roman" => CounterStyle::LowerRoman,
            "upper-roman" => CounterStyle::UpperRoman,
            "lower-alpha" | "lower-latin" => CounterStyle::LowerAlpha,
            "upper-alpha" | "upper-latin" => CounterStyle::UpperAlpha,
            "lower-greek" => CounterStyle::LowerGreek,
            "cjk-decimal" => CounterStyle::CjkDecimal,
            "hiragana" => CounterStyle::Hiragana,
            "katakana" => CounterStyle::Katakana,
            "hiragana-iroha" => CounterStyle::HiraganaIroha,
            "katakana-iroha" => CounterStyle::KatakanaIroha,
            _ => return None,
        })
    }

    /// 列表标记的 suffix：日文假名与 cjk-decimal 用「、」，其余为 ". "。
    pub fn suffix(self) -> &'static str {
        match self {
            CounterStyle::CjkDecimal
            | CounterStyle::Hiragana
            | CounterStyle::Katakana
            | CounterStyle::HiraganaIroha
            | CounterStyle::KatakanaIroha => "、",
            _ => ". ",
        }
    }

    /// 计数器值的表示（不含 suffix）。
    pub fn representation(self, value: i32) -> String {
        match self {
            CounterStyle::Decimal => numeric_with_sign(value, "0123456789", 0),
            CounterStyle::DecimalLeadingZero => numeric_with_sign(value, "0123456789", 2),
            CounterStyle::CjkDecimal => numeric_with_sign(value, CJK_DECIMAL, 0),
            CounterStyle::LowerRoman | CounterStyle::UpperRoman => {
                // additive 系统，range 1..=3999，越界退回 decimal。
                if !(1..=3999).contains(&value) {
                    return CounterStyle::Decimal.representation(value);
                }
                let upper = roman(value);
                if self == CounterStyle::LowerRoman {
                    upper.to_ascii_lowercase()
                } else {
                    upper
                }
            }
            CounterStyle::LowerAlpha => alphabetic(value, LOWER_ALPHA),
            CounterStyle::UpperAlpha => alphabetic(value, UPPER_ALPHA),
            CounterStyle::LowerGreek => alphabetic(value, LOWER_GREEK),
            CounterStyle::Hiragana => alphabetic(value, HIRAGANA),
            CounterStyle::Katakana => alphabetic(value, KATAKANA),
            CounterStyle::HiraganaIroha => alphabetic(value, HIRAGANA_IROHA),
            CounterStyle::KatakanaIroha => alphabetic(value, KATAKANA_IROHA),
        }
    }
}

/// numeric 系统；负数加 "-"，pad 宽度扣除负号长度（§3.1.6 pad）。
fn numeric_with_sign(value: i32, symbols: &str, pad: usize) -> String {
    let digits: Vec<char> = symbols.chars().collect();
    let base = digits.len() as u64;
    let mut n = u64::from(value.unsigned_abs());
    let mut out: Vec<char> = Vec::new();
    loop {
        out.push(digits[(n % base) as usize]);
        n /= base;
        if n == 0 {
            break;
        }
    }
    let sign = usize::from(value < 0);
    while out.len() + sign < pad {
        out.push(digits[0]);
    }
    if value < 0 {
        out.push('-');
    }
    out.iter().rev().collect()
}

/// alphabetic 系统，range 1..∞；小于 1 退回 decimal。
fn alphabetic(value: i32, symbols: &str) -> String {
    if value < 1 {
        return CounterStyle::Decimal.representation(value);
    }
    let letters: Vec<char> = symbols.chars().collect();
    let base = letters.len() as u64;
    let mut n = u64::from(value.unsigned_abs());
    let mut out: Vec<char> = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(letters[(n % base) as usize]);
        n /= base;
    }
    out.iter().rev().collect()
}

fn roman(mut value: i32) -> String {
    let mut out = String::new();
    for (weight, symbol) in ROMAN_UPPER {
        while value >= weight {
            out.push_str(symbol);
            value -= weight;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::CounterStyle;

    #[test]
    fn predefined_representations() {
        assert_eq!(CounterStyle::Decimal.representation(-12), "-12");
        assert_eq!(CounterStyle::DecimalLeadingZero.representation(7), "07");
        assert_eq!(CounterStyle::DecimalLeadingZero.representation(-7), "-7");
        assert_eq!(CounterStyle::LowerRoman.representation(1994), "mcmxciv");
        assert_eq!(CounterStyle::UpperRoman.representation(4000), "4000");
        assert_eq!(CounterStyle::LowerAlpha.representation(27), "aa");
        assert_eq!(CounterStyle::UpperAlpha.representation(0), "0");
        assert_eq!(CounterStyle::LowerGreek.representation(24), "ω");
        assert_eq!(CounterStyle::CjkDecimal.representation(2026), "二〇二六");
        assert_eq!(CounterStyle::Hiragana.representation(3), "う");
        assert_eq!(CounterStyle::KatakanaIroha.representation(1), "イ");
        assert_eq!(CounterStyle::Hiragana.suffix(), "、");
        assert_eq!(
            CounterStyle::parse("Lower-Latin"),
            Some(CounterStyle::LowerAlpha)
        );
        assert_eq!(CounterStyle::parse("disc"), None);
    }
}
