//! CSS Values and Units Level 4 §6 / §10：视口相对单位（`vw`/`vh`/`vmin`/`vmax`）与
//! 数学函数（`calc()`、`min()`、`max()`、`clamp()`）求值器。

/// 长度求值所需的字号与视口上下文（单位均为 CSS px）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LengthContext {
    pub em: f64,
    pub root_fs: f64,
    pub viewport_w: f64,
    pub viewport_h: f64,
    pub percent_base: Option<f64>,
}

/// 解析 CSS 长度表达式（支持纯长度与 `calc()` / `min()` / `max()` / `clamp()`）为 CSS px。
pub fn eval_length_px(raw: &str, ctx: LengthContext) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(px) = parse_simple_length_px(trimmed, ctx) {
        return Some(px);
    }
    let lower_prefix = trimmed.get(..6).unwrap_or(trimmed).to_ascii_lowercase();
    if lower_prefix.starts_with("calc(")
        || lower_prefix.starts_with("min(")
        || lower_prefix.starts_with("max(")
        || lower_prefix.starts_with("clamp(")
    {
        let mut p = Parser::new(trimmed, ctx);
        let val = p.parse_func()?;
        p.skip_ws();
        if p.pos != p.src.len() || !val.value.is_finite() {
            return None;
        }
        if val.is_length || val.value == 0.0 {
            return Some(val.value);
        }
    }
    None
}

/// 解析不含数学函数的单个 CSS 长度记号（如 `0`、`12px`、`1.5em`、`7vw`、`10pt`）。
pub fn parse_simple_length_px(raw: &str, ctx: LengthContext) -> Option<f64> {
    let val = raw.trim();
    if val == "0" || val == "+0" || val == "-0" {
        return Some(0.0);
    }
    if let Some(s) = strip_unit_ci(val, "px") {
        return parse_finite(s);
    }
    if let Some(s) = strip_unit_ci(val, "rem") {
        return parse_finite(s).map(|n| n * ctx.root_fs);
    }
    if let Some(s) = strip_unit_ci(val, "em") {
        return parse_finite(s).map(|n| n * ctx.em);
    }
    if let Some(s) = strip_unit_ci(val, "vw") {
        return parse_finite(s).map(|n| n * ctx.viewport_w / 100.0);
    }
    if let Some(s) = strip_unit_ci(val, "vh") {
        return parse_finite(s).map(|n| n * ctx.viewport_h / 100.0);
    }
    if let Some(s) = strip_unit_ci(val, "vmin") {
        return parse_finite(s).map(|n| n * ctx.viewport_w.min(ctx.viewport_h) / 100.0);
    }
    if let Some(s) = strip_unit_ci(val, "vmax") {
        return parse_finite(s).map(|n| n * ctx.viewport_w.max(ctx.viewport_h) / 100.0);
    }
    if let Some(s) = strip_unit_ci(val, "pt") {
        return parse_finite(s).map(|n| n * (4.0 / 3.0));
    }
    if let Some(s) = strip_unit_ci(val, "pc") {
        return parse_finite(s).map(|n| n * 16.0);
    }
    if let Some(s) = strip_unit_ci(val, "in") {
        return parse_finite(s).map(|n| n * 96.0);
    }
    if let Some(s) = strip_unit_ci(val, "cm") {
        return parse_finite(s).map(|n| n * (96.0 / 2.54));
    }
    if let Some(s) = strip_unit_ci(val, "mm") {
        return parse_finite(s).map(|n| n * (96.0 / 25.4));
    }
    if let Some(base) = ctx.percent_base {
        if let Some(s) = val.strip_suffix('%') {
            return parse_finite(s).map(|n| base * n / 100.0);
        }
    }
    None
}

/// 解析 `cqw` 容器查询宽度单位（CSS Containment 3 §4）。
pub fn parse_cqw(raw: &str) -> Option<f64> {
    let val = raw.trim();
    strip_unit_ci(val, "cqw").and_then(parse_finite)
}

fn strip_unit_ci<'a>(s: &'a str, unit: &str) -> Option<&'a str> {
    if s.len() <= unit.len() {
        return None;
    }
    let split = s.len() - unit.len();
    if s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(unit) {
        Some(&s[..split])
    } else {
        None
    }
}

fn parse_finite(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

#[derive(Debug, Clone, Copy)]
struct MathVal {
    value: f64,
    is_length: bool,
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    ctx: LengthContext,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, ctx: LengthContext) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            ctx,
            depth: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_func(&mut self) -> Option<MathVal> {
        self.depth += 1;
        if self.depth > 32 {
            return None;
        }
        self.skip_ws();
        let name_start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
            self.pos += 1;
        }
        let name = &self.src[name_start..self.pos];
        if self.peek() != Some(b'(') {
            self.depth -= 1;
            return None;
        }
        self.pos += 1; // '('

        let res = if name.eq_ignore_ascii_case("calc") {
            let v = self.parse_sum()?;
            self.skip_ws();
            if self.peek() != Some(b')') {
                None
            } else {
                self.pos += 1;
                Some(v)
            }
        } else if name.eq_ignore_ascii_case("min") {
            let args = self.parse_arg_list()?;
            if args.is_empty() {
                None
            } else {
                let is_len = args.iter().any(|a| a.is_length);
                let mut acc = args[0].value;
                for a in &args[1..] {
                    acc = acc.min(a.value);
                }
                Some(MathVal {
                    value: acc,
                    is_length: is_len,
                })
            }
        } else if name.eq_ignore_ascii_case("max") {
            let args = self.parse_arg_list()?;
            if args.is_empty() {
                None
            } else {
                let is_len = args.iter().any(|a| a.is_length);
                let mut acc = args[0].value;
                for a in &args[1..] {
                    acc = acc.max(a.value);
                }
                Some(MathVal {
                    value: acc,
                    is_length: is_len,
                })
            }
        } else if name.eq_ignore_ascii_case("clamp") {
            let args = self.parse_arg_list()?;
            if args.len() != 3 {
                None
            } else {
                // CSS Values 4 §10.2：clamp(MIN, VAL, MAX) = max(MIN, min(VAL, MAX))。
                let is_len = args.iter().any(|a| a.is_length);
                let val = args[0].value.max(args[1].value.min(args[2].value));
                Some(MathVal {
                    value: val,
                    is_length: is_len,
                })
            }
        } else {
            None
        };
        self.depth -= 1;
        res
    }

    fn parse_arg_list(&mut self) -> Option<Vec<MathVal>> {
        let mut args: Vec<MathVal> = Vec::new();
        loop {
            let v = self.parse_sum()?;
            args.push(v);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b')') => {
                    self.pos += 1;
                    return Some(args);
                }
                _ => return None,
            }
        }
    }

    fn parse_sum(&mut self) -> Option<MathVal> {
        let mut lhs = self.parse_product()?;
        loop {
            let before_ws = self.pos;
            self.skip_ws();
            let had_ws_before = self.pos > before_ws;
            let op = match self.peek() {
                Some(b'+') => b'+',
                Some(b'-') => b'-',
                _ => break,
            };
            // CSS Values 4 §10.8：`+` / `-` 运算符两侧需要空白（或前接 `)`）。
            let after_op = self.bytes.get(self.pos + 1).copied();
            if !had_ws_before && after_op.is_none_or(|b| !b.is_ascii_whitespace()) {
                break;
            }
            self.pos += 1;
            let rhs = self.parse_product()?;
            let is_len = if lhs.is_length == rhs.is_length {
                lhs.is_length
            } else if lhs.value == 0.0 || rhs.value == 0.0 {
                lhs.is_length || rhs.is_length
            } else {
                return None;
            };
            let v = if op == b'+' {
                lhs.value + rhs.value
            } else {
                lhs.value - rhs.value
            };
            if !v.is_finite() {
                return None;
            }
            lhs = MathVal {
                value: v,
                is_length: is_len,
            };
        }
        Some(lhs)
    }

    fn parse_product(&mut self) -> Option<MathVal> {
        let mut lhs = self.parse_unary()?;
        loop {
            self.skip_ws();
            let op = match self.peek() {
                Some(b'*') => b'*',
                Some(b'/') => b'/',
                _ => break,
            };
            self.pos += 1;
            let rhs = self.parse_unary()?;
            let (v, is_len) = if op == b'*' {
                if lhs.is_length && rhs.is_length {
                    return None;
                }
                (lhs.value * rhs.value, lhs.is_length || rhs.is_length)
            } else {
                if rhs.value == 0.0 {
                    return None;
                }
                if !lhs.is_length && rhs.is_length {
                    return None;
                }
                (lhs.value / rhs.value, lhs.is_length && !rhs.is_length)
            };
            if !v.is_finite() {
                return None;
            }
            lhs = MathVal {
                value: v,
                is_length: is_len,
            };
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<MathVal> {
        self.skip_ws();
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(b'-') => {
                self.pos += 1;
                let mut v = self.parse_unary()?;
                v.value = -v.value;
                Some(v)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<MathVal> {
        self.skip_ws();
        let ch = self.peek()?;
        if ch == b'(' {
            self.pos += 1;
            let v = self.parse_sum()?;
            self.skip_ws();
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return Some(v);
        }
        if ch.is_ascii_alphabetic() {
            return self.parse_func();
        }
        // 解析数字及其可选单位（如 `33.6px`、`7vw`、`1.26`、`50%`）。
        let start = self.pos;
        let mut seen_dot = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() {
                self.pos += 1;
            } else if b == b'.' && !seen_dot {
                seen_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return None;
        }
        let num_end = self.pos;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_alphabetic() || self.bytes[self.pos] == b'%')
        {
            self.pos += 1;
        }
        let token = &self.src[start..self.pos];
        if self.pos == num_end {
            let n = parse_finite(token)?;
            Some(MathVal {
                value: n,
                is_length: false,
            })
        } else {
            let px = parse_simple_length_px(token, self.ctx)?;
            Some(MathVal {
                value: px,
                is_length: true,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 20.0,
            root_fs: 16.0,
            viewport_w: 400.0,
            viewport_h: 800.0,
            percent_base: Some(250.0),
        }
    }

    fn assert_near(actual: Option<f64>, expected: f64) {
        let v = actual.unwrap_or_else(|| panic!("期望 {expected}，实际 None"));
        assert!(
            (v - expected).abs() < 1e-9,
            "实际 {v} 与期望 {expected} 偏差过大"
        );
    }

    #[test]
    fn simple_units_and_cqw() {
        let c = ctx();
        assert_near(parse_simple_length_px("0", c), 0.0);
        assert_near(parse_simple_length_px("+0", c), 0.0);
        assert_near(parse_simple_length_px("-0", c), 0.0);
        assert_near(parse_simple_length_px("12.5px", c), 12.5);
        assert_near(parse_simple_length_px("-4PX", c), -4.0);
        assert_near(parse_simple_length_px("1.5em", c), 30.0);
        assert_near(parse_simple_length_px("2REM", c), 32.0);
        assert_near(parse_simple_length_px("10vw", c), 40.0);
        assert_near(parse_simple_length_px("5vh", c), 40.0);
        assert_near(parse_simple_length_px("10vmin", c), 40.0);
        assert_near(parse_simple_length_px("10vmax", c), 80.0);
        assert_near(parse_simple_length_px("12pt", c), 16.0);
        assert_near(parse_simple_length_px("2pc", c), 32.0);
        assert_near(parse_simple_length_px("1in", c), 96.0);
        assert_near(parse_simple_length_px("2.54cm", c), 96.0);
        assert_near(parse_simple_length_px("25.4mm", c), 96.0);
        assert_near(parse_simple_length_px("20%", c), 50.0);

        let no_pct = LengthContext {
            percent_base: None,
            ..c
        };
        assert_eq!(parse_simple_length_px("20%", no_pct), None);

        assert_near(parse_cqw("100cqw"), 100.0);
        assert_near(parse_cqw(" 50.5CQW "), 50.5);
        assert_eq!(parse_cqw("50px"), None);
        assert_eq!(parse_cqw("cqw"), None);
    }

    #[test]
    fn calc_min_max_clamp_and_precedence() {
        let c = ctx();
        assert_near(eval_length_px("calc(10px + 2 * 5px)", c), 20.0);
        assert_near(eval_length_px("calc((10px + 2px) * 3 / 2)", c), 18.0);
        assert_near(eval_length_px("calc(1rem + 1em - 2vw)", c), 28.0);
        assert_near(eval_length_px("calc(50% - 25px)", c), 100.0);
        assert_near(eval_length_px("calc(-10px + +4px)", c), -6.0);
        assert_near(eval_length_px("calc(0 + 12px)", c), 12.0);
        assert_near(eval_length_px("calc(10px - 10px)", c), 0.0);
        assert_near(eval_length_px("CALC(2 * 3rem)", c), 96.0);

        assert_near(eval_length_px("min(100px, 50%, 10vw)", c), 40.0);
        assert_near(eval_length_px("max(10px, 1em, calc(1rem + 8px))", c), 24.0);
        assert_near(eval_length_px("clamp(20px, 10vw, 32px)", c), 32.0);
        assert_near(eval_length_px("clamp(20px, 2vw, 32px)", c), 20.0);
        assert_near(eval_length_px("clamp(20px, 6vw, 32px)", c), 24.0);
        // CSS Values 4 §10.2 clamp()：MIN 大于 MAX 时 MIN 胜出。
        assert_near(eval_length_px("clamp(50px, 30px, 20px)", c), 50.0);
    }

    #[test]
    fn rejects_invalid_expressions_dimensions_and_overflow() {
        let c = ctx();
        assert_eq!(eval_length_px("", c), None);
        assert_eq!(eval_length_px("auto", c), None);
        assert_eq!(eval_length_px("12", c), None);
        // CSS Values 4 §10.8 语法：`+` / `-` 两侧必须有空白。
        assert_eq!(eval_length_px("calc(10px+5px)", c), None);
        assert_eq!(eval_length_px("calc(10px-5px)", c), None);
        // 维度非法：长度 * 长度、数 / 长度、长度 + 非零无单位数、除以零。
        assert_eq!(eval_length_px("calc(10px * 2px)", c), None);
        assert_eq!(eval_length_px("calc(10 / 2px)", c), None);
        assert_eq!(eval_length_px("calc(10px + 5)", c), None);
        assert_eq!(eval_length_px("calc(10px / 0)", c), None);
        // 无单位非零结果不是合法长度。
        assert_eq!(eval_length_px("calc(2 + 3)", c), None);
        // 参数个数与括号错误、尾随垃圾、超深嵌套、非 ASCII。
        assert_eq!(eval_length_px("clamp(10px, 20px)", c), None);
        assert_eq!(eval_length_px("clamp(10px, 20px, 30px, 40px)", c), None);
        assert_eq!(eval_length_px("calc(10px", c), None);
        assert_eq!(eval_length_px("calc(10px) extra", c), None);
        assert_eq!(eval_length_px("calc(日本語)", c), None);

        let mut deep = "10px".to_owned();
        for _ in 0..40 {
            deep = format!("calc({deep})");
        }
        assert_eq!(eval_length_px(&deep, c), None);
    }
}
