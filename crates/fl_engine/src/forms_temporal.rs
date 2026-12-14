//! 多字段日期 / 时间输入（date、time、datetime-local、month、week），按 Chromium 158 Linux 的
//! `MultipleFieldsTemporalInputTypeView`、`DateTimeEditElement` 与 input_multiple_fields.css 对齐。
//!
//! 影子结构（`CreateShadowSubtree`）：
//! ```text
//! input
//! └ ::-internal-datetime-container            display: flex; align-items: center
//!   ├ ::-webkit-datetime-edit                 flex: 1; min-width: 0; overflow: hidden; width = 各字段最大宽度之和
//!   │ └ ::-webkit-datetime-edit-fields-wrapper  inline-block; padding: 1px 0; white-space: pre
//!   │   ├ ::-webkit-datetime-edit-*-field     inline; padding: 1px
//!   │   └ ::-webkit-datetime-edit-text        inline（格式里的字面文字）
//!   └ ::-webkit-calendar-picker-indicator     日历 / 时钟图标（`SupportsCalendarPicker` 对五种类型都为真）
//! ```
//! 字段顺序与字面文字来自区域格式。参考端以 en-US 运行，这里内置 ICU en 的模式：
//! 短日期 `M/d/yy`、短时间 `h:mm a`、中时间 `h:mm:ss a`、短日期时间 `M/d/yy, h:mm a`（CLDR 42 起
//! 时间与 `a` 之间是 U+202F 窄不换行空格）、
//! 月份骨架 `yyyyMMMM` → `MMMM y`，以及 `IDS_FORM_INPUT_WEEK_TEMPLATE` 的 `Week $2, $1`。
//! 其他语言的模式尚未内置，同样按 en 呈现。
//! 选择器弹窗属于平台对话框，不在范围内，只画静态外观。
use super::super::{
    AlignItems, ComputedStyle, Direction, Display, DomTree, LengthOrAuto, MinSize, NodeId,
    NodeKind, Overflow, WhiteSpace,
};
use super::{push_element, push_text, text_width, Control, Kind, Styles};
use crate::fonts::FontRegistry;
use std::collections::BTreeMap;

/// 多字段输入的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Type {
    Date,
    Time,
    DateTimeLocal,
    Month,
    Week,
}

impl Type {
    /// `type` 属性（已转小写、去空白）对应的类型。
    pub(crate) fn parse(ty: &str) -> Option<Self> {
        Some(match ty {
            "date" => Self::Date,
            "time" => Self::Time,
            "datetime-local" => Self::DateTimeLocal,
            "month" => Self::Month,
            "week" => Self::Week,
            _ => return None,
        })
    }
}

/// 字段宽度候选写在影子字段元素的这个属性里（以换行分隔），供 `edit_width` 在排版时测量。
const WIDTHS_ATTR: &str = "fl-widths";

/// `DateComponents::MaximumYear()`：年份字段的最大值（`FormatValue` 按 6 位输出）。
const MAXIMUM_YEAR: &str = "275760";

/// ICU en 的完整月份名（`LocaleIcu::MonthLabels`）。
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// 解析后的取值（HTML §2.3.5 的日期 / 时间字符串）。缺失的分量为 `None`。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Value {
    year: Option<i64>,
    month: Option<u32>,
    day: Option<u32>,
    week: Option<u32>,
    hour: Option<u32>,
    minute: Option<u32>,
    second: Option<u32>,
    millisecond: Option<u32>,
}

/// 至少 `min` 位的十进制数字，返回值与剩余部分。
fn digits(s: &str, min: usize, max: usize) -> Option<(i64, &str)> {
    let len = s.bytes().take_while(u8::is_ascii_digit).count();
    if len < min || len > max {
        return None;
    }
    Some((s[..len].parse().ok()?, &s[len..]))
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// ISO 周年的周数（HTML「week-number-of-the-last-day」：52 或 53）。
fn weeks_in_year(year: i64) -> u32 {
    // 1 月 1 日是星期几（0 = 星期一），按 Zeller 同余推算。
    let y = year - 1;
    let jan1 = (y + y / 4 - y / 100 + y / 400) % 7; // 0 = 星期一（公历 1 年 1 月 1 日为星期一）
    if jan1 == 3 || (jan1 == 2 && is_leap(year)) {
        53
    } else {
        52
    }
}

/// `YYYY-MM`（年至少 4 位且大于 0）。
fn parse_month(s: &str) -> Option<(i64, u32, &str)> {
    let (year, rest) = digits(s, 4, 6)?;
    let rest = rest.strip_prefix('-')?;
    let (month, rest) = digits(rest, 2, 2)?;
    (year > 0 && (1..=12).contains(&month)).then_some((year, month as u32, rest))
}

/// `YYYY-MM-DD`。
fn parse_date(s: &str) -> Option<(i64, u32, u32, &str)> {
    let (year, month, rest) = parse_month(s)?;
    let rest = rest.strip_prefix('-')?;
    let (day, rest) = digits(rest, 2, 2)?;
    let day = day as u32;
    (day >= 1 && day <= days_in_month(year, month)).then_some((year, month, day, rest))
}

/// `HH:MM[:SS[.s{1,3}]]`。
fn parse_time(s: &str) -> Option<(u32, u32, u32, u32, &str)> {
    let (hour, rest) = digits(s, 2, 2)?;
    let rest = rest.strip_prefix(':')?;
    let (minute, mut rest) = digits(rest, 2, 2)?;
    let (mut second, mut ms) = (0, 0);
    if let Some(r) = rest.strip_prefix(':') {
        let (sec, r) = digits(r, 2, 2)?;
        second = sec;
        rest = r;
        if let Some(r) = rest.strip_prefix('.') {
            let len = r.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=3).contains(&len) {
                return None;
            }
            let frac: i64 = r[..len].parse().ok()?;
            ms = frac * 10_i64.pow(3 - len as u32);
            rest = &r[len..];
        }
    }
    (hour < 24 && minute < 60 && second < 60).then_some((
        hour as u32,
        minute as u32,
        second as u32,
        ms as u32,
        rest,
    ))
}

impl Value {
    /// 按类型解析 `value` 属性；不合法时为空值（各字段显示占位符）。
    fn parse(ty: Type, raw: &str) -> Self {
        Self::try_parse(ty, raw).unwrap_or_default()
    }

    fn try_parse(ty: Type, raw: &str) -> Option<Self> {
        let mut v = Self::default();
        let rest = match ty {
            Type::Date => {
                let (y, m, d, rest) = parse_date(raw)?;
                (v.year, v.month, v.day) = (Some(y), Some(m), Some(d));
                rest
            }
            Type::Month => {
                let (y, m, rest) = parse_month(raw)?;
                (v.year, v.month) = (Some(y), Some(m));
                rest
            }
            Type::Week => {
                let (year, rest) = digits(raw, 4, 6)?;
                let rest = rest.strip_prefix("-W")?;
                let (week, rest) = digits(rest, 2, 2)?;
                let week = week as u32;
                if year <= 0 || week < 1 || week > weeks_in_year(year) {
                    return None;
                }
                (v.year, v.week) = (Some(year), Some(week));
                rest
            }
            Type::Time => {
                let (h, m, sec, ms, rest) = parse_time(raw)?;
                (v.hour, v.minute, v.second, v.millisecond) =
                    (Some(h), Some(m), Some(sec), Some(ms));
                rest
            }
            Type::DateTimeLocal => {
                let (y, mo, d, rest) = parse_date(raw)?;
                let rest = rest.strip_prefix(['T', ' '])?;
                let (h, mi, sec, ms, rest) = parse_time(rest)?;
                (v.year, v.month, v.day) = (Some(y), Some(mo), Some(d));
                (v.hour, v.minute, v.second, v.millisecond) =
                    (Some(h), Some(mi), Some(sec), Some(ms));
                rest
            }
        };
        rest.is_empty().then_some(v)
    }
}

/// 一段编辑区内容：字段（可见文字与宽度候选）或格式里的字面文字。
#[derive(Debug, Clone, PartialEq)]
enum Token {
    Field {
        pseudo: &'static str,
        text: String,
        widths: Vec<String>,
    },
    Literal(String),
}

/// 数值字段（`DateTimeNumericFieldElement`）：可见值按 `FormatValue` 补零，宽度候选为占位符、
/// 最大值与当前值。
fn numeric(pseudo: &'static str, value: Option<i64>, placeholder: &str, max: &str) -> Token {
    let pad = max.len().clamp(2, 4);
    let text = value.map_or_else(|| placeholder.to_owned(), |v| format!("{v:0pad$}"));
    Token::Field {
        pseudo,
        widths: vec![placeholder.to_owned(), max.to_owned(), text.clone()],
        text,
    }
}

/// 符号字段（`DateTimeSymbolicFieldElement`）：空值显示与最长符号等长的连字符。
fn symbolic(pseudo: &'static str, value: Option<usize>, symbols: &[&str]) -> Token {
    let longest = symbols.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let empty = "-".repeat(longest);
    let text = value
        .and_then(|i| symbols.get(i))
        .map_or_else(|| empty.clone(), |s| (*s).to_owned());
    let mut widths: Vec<String> = symbols.iter().map(|s| (*s).to_owned()).collect();
    widths.push(empty);
    Token::Field {
        pseudo,
        text,
        widths,
    }
}

fn literal(s: &str) -> Token {
    Token::Literal(s.to_owned())
}

/// 时间部分：`h:mm a`，需要秒时 `h:mm:ss a`，需要毫秒时在秒后接小数点与 3 位毫秒。
fn time_tokens(out: &mut Vec<Token>, v: Value, seconds: bool, millis: bool) {
    let hour12 = v
        .hour
        .map(|h| i64::from(if h % 12 == 0 { 12 } else { h % 12 }));
    out.push(numeric(
        "-webkit-datetime-edit-hour-field",
        hour12,
        "--",
        "12",
    ));
    out.push(literal(":"));
    out.push(numeric(
        "-webkit-datetime-edit-minute-field",
        v.minute.map(i64::from),
        "--",
        "59",
    ));
    if seconds || millis {
        out.push(literal(":"));
        out.push(numeric(
            "-webkit-datetime-edit-second-field",
            v.second.map(i64::from),
            "--",
            "59",
        ));
        if millis {
            out.push(literal("."));
            out.push(numeric(
                "-webkit-datetime-edit-millisecond-field",
                v.millisecond.map(i64::from),
                "---",
                "999",
            ));
        }
    }
    // ICU en 的 `h:mm\u{202F}a`：上下午标记前是窄不换行空格（参考端字面文字码位为 U+202F）。
    out.push(literal("\u{202F}"));
    out.push(symbolic(
        "-webkit-datetime-edit-ampm-field",
        v.hour.map(|h| usize::from(h >= 12)),
        &["AM", "PM"],
    ));
}

/// 日期部分：`M/d/yy`（月、日为数值字段，年份字段总是完整年份）。
fn date_tokens(out: &mut Vec<Token>, v: Value) {
    out.push(numeric(
        "-webkit-datetime-edit-month-field",
        v.month.map(i64::from),
        "mm",
        "12",
    ));
    out.push(literal("/"));
    out.push(numeric(
        "-webkit-datetime-edit-day-field",
        v.day.map(i64::from),
        "dd",
        "31",
    ));
    out.push(literal("/"));
    out.push(numeric(
        "-webkit-datetime-edit-year-field",
        v.year,
        "yyyy",
        MAXIMUM_YEAR,
    ));
}

/// `ShouldHaveSecondField` / `need_millisecond_field`：取值带秒或毫秒，或步长（秒，默认 60）
/// 不是整分钟 / 整秒时显示对应字段。
fn second_fields(step: Option<&str>, v: Value) -> (bool, bool) {
    let step_ms = step
        .filter(|s| !s.trim().eq_ignore_ascii_case("any"))
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.)
        .map_or(60_000., |s| (s * 1000.).round());
    let ms = v.millisecond.unwrap_or(0) != 0 || step_ms % 1000. != 0.;
    let sec = ms || v.second.unwrap_or(0) != 0 || step_ms % 60_000. != 0.;
    (sec, ms)
}

/// 按类型与取值生成编辑区内容。
fn tokens(ty: Type, raw: Option<&str>, step: Option<&str>) -> Vec<Token> {
    let v = raw.map_or_else(Value::default, |r| Value::parse(ty, r));
    let mut out = Vec::new();
    match ty {
        Type::Date => date_tokens(&mut out, v),
        Type::Time => {
            let (sec, ms) = second_fields(step, v);
            time_tokens(&mut out, v, sec, ms);
        }
        Type::DateTimeLocal => {
            date_tokens(&mut out, v);
            out.push(literal(", "));
            let (sec, ms) = second_fields(step, v);
            time_tokens(&mut out, v, sec, ms);
        }
        Type::Month => {
            out.push(symbolic(
                "-webkit-datetime-edit-month-field",
                v.month.map(|m| m as usize - 1),
                &MONTHS,
            ));
            out.push(literal(" "));
            out.push(numeric(
                "-webkit-datetime-edit-year-field",
                v.year,
                "----",
                MAXIMUM_YEAR,
            ));
        }
        Type::Week => {
            out.push(literal("Week "));
            out.push(numeric(
                "-webkit-datetime-edit-week-field",
                v.week.map(i64::from),
                "--",
                "53",
            ));
            out.push(literal(", "));
            out.push(numeric(
                "-webkit-datetime-edit-year-field",
                v.year,
                "----",
                MAXIMUM_YEAR,
            ));
        }
    }
    out
}

/// 影子元素的基础样式：继承宿主，块级，不带宿主的盒装饰。
fn part(host: &ComputedStyle, display: Display) -> ComputedStyle {
    let mut s = ComputedStyle::inherit_from(host);
    s.display = display;
    s
}

fn push_with_attrs(
    tree: &mut DomTree,
    parent: NodeId,
    tag: &str,
    attrs: BTreeMap<String, String>,
) -> NodeId {
    let id = push_element(tree, parent, tag);
    if let NodeKind::Element { attrs: a, .. } = &mut tree.nodes[id].kind {
        *a = attrs;
    }
    id
}

/// 建立多字段输入的影子内容（真实子节点由调用方隐藏）。
pub(super) fn build(
    tree: &mut DomTree,
    computed: &mut Styles,
    id: NodeId,
    host: &ComputedStyle,
    control: Control,
    ty: Type,
) {
    let raw = tree.attr(id, "value").map(str::to_owned);
    let step = tree.attr(id, "step").map(str::to_owned);
    let readonly = tree.attr(id, "readonly").is_some();

    // 容器：`display: flex; align-items: center`，内联样式 `unicode-bidi: normal`。
    let container = push_element(tree, id, "::-internal-datetime-container");
    let mut s = part(host, Display::Flex);
    s.align_items = AlignItems::Center;
    computed.insert(container, s);

    // 编辑区：`flex: 1; min-width: 0; overflow: hidden`；宽度由 `edit_width` 在排版时给出。
    let edit = push_element(tree, container, "::-webkit-datetime-edit");
    let mut s = part(host, Display::Block);
    s.flex_grow = 1.;
    s.flex_shrink = 1.;
    s.flex_basis = LengthOrAuto::Percent(0.);
    s.min_width = MinSize::Px(0.);
    s.overflow_x = Overflow::Hidden;
    s.overflow_y = Overflow::Hidden;
    s.overflow_scroll_or_clip = true;
    s.control = Some(control.shadow(Kind::DateTimeEdit));
    computed.insert(edit, s);

    // 字段外层：`inline-block; padding: 1px 0; white-space: pre`。
    let wrapper = push_element(tree, edit, "::-webkit-datetime-edit-fields-wrapper");
    let mut s = part(host, Display::InlineBlock);
    s.padding = [1., 0., 1., 0.];
    s.white_space = WhiteSpace::Pre;
    computed.insert(wrapper, s.clone());
    let wrapper_style = s;

    for token in tokens(ty, raw.as_deref(), step.as_deref()) {
        match token {
            Token::Field {
                pseudo,
                text,
                widths,
            } => {
                let mut attrs = BTreeMap::new();
                attrs.insert(WIDTHS_ATTR.to_owned(), widths.join("\n"));
                let field = push_with_attrs(tree, wrapper, pseudo, attrs);
                // 字段：`display: inline; padding: 1px; font: inherit`。
                let mut s = part(&wrapper_style, Display::Inline);
                s.padding = [1.; 4];
                computed.insert(field, s);
                push_text(tree, field, text);
            }
            Token::Literal(text) => {
                let lit = push_element(tree, wrapper, "-webkit-datetime-edit-text");
                computed.insert(lit, part(&wrapper_style, Display::Inline));
                push_text(tree, lit, text);
            }
        }
    }

    // 日历 / 时钟图标：禁用或只读时 `visibility: hidden`（仍占位，不绘制）。
    let indicator = push_element(tree, container, "::-webkit-calendar-picker-indicator");
    let mut s = part(host, Display::Block);
    // Blink 把计算后的长度存成 float（`Length::Fixed`），再截断到 LayoutUnit：
    // 13.333333px × 1.05 = 13.9999997 存成 float 恰为 14，而不是截断成 13.984375。
    let em = |v: f64| crate::text::floor_layout_unit(f64::from((host.font_size * v) as f32));
    if ty == Type::Time {
        let side = em(1.05);
        s.width = LengthOrAuto::Px(side);
        s.height = LengthOrAuto::Px(side);
        s.padding = [3.; 4];
        if host.direction == Direction::Rtl {
            s.margin[1] = 8.;
        } else {
            s.margin[3] = 8.;
        }
    } else {
        let side = em(1.);
        s.width = LengthOrAuto::Px(side);
        s.height = LengthOrAuto::Px(side);
        s.padding = [2.; 4];
    }
    s.flex_shrink = 1.;
    let mut indicator_control = control.shadow(Kind::PickerIndicator(ty));
    indicator_control.disabled = control.disabled || readonly;
    s.control = Some(indicator_control);
    computed.insert(indicator, s);
}

/// `DateTimeEditElement::CustomStyleForLayoutObject`：字段取 `MaximumWidth`（候选文字最宽者加
/// 左右内边距），字面文字取自身宽度，合计后向上取整。测量都用编辑区自身的样式。
///
/// `DateTimeFieldElement::MaximumWidth` 的内边距写成 `2 * GetDocument().DevicePixelRatio()`，
/// 与文字宽度（CSS 像素）直接相加：设备像素比为 2 时每个字段加 4px，而不是 html.css 里的
/// 实际内边距 2px。参考端（CfT 158，dpr 2）的编辑区宽度与此一致。
pub(super) fn edit_width(
    dom: &DomTree,
    id: NodeId,
    style: &ComputedStyle,
    fonts: &FontRegistry,
    device_pixel_ratio: f64,
) -> f64 {
    // input_multiple_fields.css 字段左右各 1px 内边距之和。
    const PADDING_LEFT_AND_RIGHT_CSS_PIXELS: f32 = 2.;
    let field_padding = PADDING_LEFT_AND_RIGHT_CSS_PIXELS * device_pixel_ratio as f32;
    // Blink 以 float 累加。
    let mut width = 0_f32;
    for &wrapper in &dom.node(id).children {
        for &child in &dom.node(wrapper).children {
            if !matches!(dom.node(child).kind, NodeKind::Element { .. }) {
                continue;
            }
            if let Some(candidates) = dom.attr(child, WIDTHS_ATTR) {
                let widest = candidates
                    .split('\n')
                    .map(|t| text_width(fonts, style, t))
                    .fold(0., f64::max);
                width += widest as f32 + field_padding;
            } else {
                let mut text = String::new();
                super::text_content(dom, child, &mut text);
                width += text_width(fonts, style, &text) as f32;
            }
        }
    }
    f64::from(width.ceil())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(tokens: &[Token]) -> String {
        tokens
            .iter()
            .map(|t| match t {
                Token::Field { text, .. } => text.as_str(),
                Token::Literal(s) => s.as_str(),
            })
            .collect()
    }

    #[test]
    fn empty_values_show_locale_placeholders() {
        assert_eq!(texts(&tokens(Type::Date, None, None)), "mm/dd/yyyy");
        assert_eq!(texts(&tokens(Type::Time, None, None)), "--:--\u{202F}--");
        assert_eq!(
            texts(&tokens(Type::DateTimeLocal, None, None)),
            "mm/dd/yyyy, --:--\u{202F}--"
        );
        assert_eq!(texts(&tokens(Type::Month, None, None)), "--------- ----");
        assert_eq!(texts(&tokens(Type::Week, None, None)), "Week --, ----");
    }

    #[test]
    fn values_are_zero_padded_and_twelve_hour() {
        assert_eq!(
            texts(&tokens(Type::Date, Some("2031-04-09"), None)),
            "04/09/2031"
        );
        assert_eq!(
            texts(&tokens(Type::Time, Some("00:05"), None)),
            "12:05\u{202F}AM"
        );
        assert_eq!(
            texts(&tokens(Type::Time, Some("13:45:30"), None)),
            "01:45:30\u{202F}PM"
        );
        assert_eq!(
            texts(&tokens(Type::Month, Some("2030-11"), None)),
            "November 2030"
        );
        assert_eq!(
            texts(&tokens(Type::Week, Some("2026-W07"), None)),
            "Week 07, 2026"
        );
        assert_eq!(
            texts(&tokens(Type::DateTimeLocal, Some("2029-02-28T18:00"), None)),
            "02/28/2029, 06:00\u{202F}PM"
        );
    }

    #[test]
    fn invalid_values_and_steps() {
        assert_eq!(
            texts(&tokens(Type::Date, Some("2030-02-30"), None)),
            "mm/dd/yyyy"
        );
        assert_eq!(
            texts(&tokens(Type::Time, Some("09:00"), Some("1"))),
            "09:00:00\u{202F}AM"
        );
        assert_eq!(
            texts(&tokens(Type::Time, Some("09:00"), Some("0.5"))),
            "09:00:00.000\u{202F}AM"
        );
        assert_eq!(
            texts(&tokens(Type::Time, Some("09:00"), Some("any"))),
            "09:00\u{202F}AM"
        );
    }

    #[test]
    fn year_field_measures_maximum_year() {
        let t = tokens(Type::Date, None, None);
        let Some(Token::Field { widths, .. }) = t.last() else {
            panic!("最后一个应是年份字段");
        };
        assert!(widths.iter().any(|w| w == MAXIMUM_YEAR));
    }
}
