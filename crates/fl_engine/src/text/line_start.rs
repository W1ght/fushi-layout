//! 排版器和命令行断行探针共用的行首上下文规则。
use icu_properties::{maps, GeneralCategory, LineBreak as UaxLb};

/// 行首重新应用 UAX #14 LB20a（`^ (HY | U+2010) × AL`，Unicode 16.0 起 U+2010 归 `HH`）：
/// break-all 允许在连字符前换行，但落在行首的连字符不能与后面的字母分离。`AL` 取 LB1 解析后的类：
/// `AL | HL | AI | SG | XX`，以及非 `Mn`/`Mc` 的 `SA`。
///
/// Chromium 对「两侧都是 ASCII」的字符对走自带的 ASCII 断行表（break-all 下 `-` 与 ASCII 字母之间
/// 可断），不经 ICU，因此这一对都是 ASCII 时不并。Chrome 160 `width: 0` 实测：`ab-cd` → `-|c`，
/// `ab-éc` → `-é`，`аб-вг` → `-в`，`ab-§c` → `-§`，`ab-กขค` → `-ก`，`‐cd` → `‐c`，`a-1` → `-|1`，
/// `ab-Ａc` → `-|Ａ`（ID 不属于 AL）。
pub(crate) fn joins_initial_hyphen(first: &str, rest: &str) -> bool {
    let lb = maps::line_break();
    let (Some(hyphen), Some(next)) = (first.chars().next(), rest.chars().next()) else {
        return false;
    };
    let is_hyphen = hyphen == '\u{2010}' || lb.get(hyphen) == UaxLb::Hyphen;
    let next_is_al = match lb.get(next) {
        UaxLb::Alphabetic
        | UaxLb::HebrewLetter
        | UaxLb::Ambiguous
        | UaxLb::Surrogate
        | UaxLb::Unknown => true,
        UaxLb::ComplexContext => !matches!(
            maps::general_category().get(next),
            GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
        ),
        _ => false,
    };
    is_hyphen && next_is_al && !(hyphen.is_ascii() && next.is_ascii())
}
