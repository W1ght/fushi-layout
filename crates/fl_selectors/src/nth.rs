//! `An+B` 微语法（CSS Syntax 3 §6，对齐 Blink `CSSSelectorParser::ConsumeANPlusB`）。

/// `An+B` 公式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nth {
    pub a: i32,
    pub b: i32,
}

impl Nth {
    /// 1 起序号 `index` 是否满足存在 `n >= 0` 使 `a*n + b == index`。
    pub fn matches(self, index: i64) -> bool {
        let (a, b) = (i64::from(self.a), i64::from(self.b));
        if a == 0 {
            return index == b;
        }
        let diff = index - b;
        diff % a == 0 && diff / a >= 0
    }

    /// 解析 `odd` / `even` / `An+B`。`input` 是去掉 `of S` 之后的部分。
    ///
    /// 词法约束照 Blink：`n` 与系数之间不能有空白（`2 n` 非法）；符号与 `B` 之间可有空白
    /// （`2n + 1`），但 `+` 后不能再跟带符号的数（`2n+ -1` 非法）；`+n` 的 `+` 必须紧贴 `n`。
    pub fn parse(input: &str) -> Option<Nth> {
        let s = input.trim_matches(is_ws);
        let lower = s.to_ascii_lowercase();
        match lower.as_str() {
            "odd" => return Some(Nth { a: 2, b: 1 }),
            "even" => return Some(Nth { a: 2, b: 0 }),
            _ => {}
        }
        // 先找 `n`：它把字符串分成「A 部分」与「B 部分」。
        let Some(n_pos) = lower.find('n') else {
            // 纯整数 B：允许前导符号，不允许内部空白。
            return Some(Nth {
                a: 0,
                b: parse_int(&lower)?,
            });
        };
        let a_part = &lower[..n_pos];
        let a = match a_part {
            "" | "+" => 1,
            "-" => -1,
            t => {
                if t.ends_with(is_ws) {
                    return None;
                }
                parse_int(t)?
            }
        };
        let rest = &lower[n_pos + 1..];
        // `n` 之后若紧跟 `-` 数字（`n-1`）或空白后带符号的数。
        let rest_trim = rest.trim_start_matches(is_ws);
        if rest_trim.is_empty() {
            return Some(Nth { a, b: 0 });
        }
        let (sign, digits) = match rest_trim.as_bytes()[0] {
            b'+' => (1, &rest_trim[1..]),
            b'-' => (-1, &rest_trim[1..]),
            _ => return None,
        };
        let digits = digits.trim_start_matches(is_ws);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let b: i32 = digits
            .parse::<i64>()
            .ok()?
            .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        Some(Nth {
            a,
            b: b.saturating_mul(sign),
        })
    }
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

/// 带可选符号的十进制整数（Blink 把越界值钳到 i32 范围）。
fn parse_int(t: &str) -> Option<i32> {
    let (neg, digits) = match t.as_bytes().first()? {
        b'+' => (false, &t[1..]),
        b'-' => (true, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let v: i64 = digits
        .parse::<i64>()
        .unwrap_or(i64::MAX)
        .min(i64::from(i32::MAX) + 1);
    let v = if neg { -v } else { v };
    Some(v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

#[cfg(test)]
mod tests {
    use super::Nth;

    #[test]
    fn parses_an_plus_b() {
        assert_eq!(Nth::parse("odd"), Some(Nth { a: 2, b: 1 }));
        assert_eq!(Nth::parse(" EVEN "), Some(Nth { a: 2, b: 0 }));
        assert_eq!(Nth::parse("3"), Some(Nth { a: 0, b: 3 }));
        assert_eq!(Nth::parse("-n+3"), Some(Nth { a: -1, b: 3 }));
        assert_eq!(Nth::parse("2n + 1"), Some(Nth { a: 2, b: 1 }));
        assert_eq!(Nth::parse("2n- 1"), Some(Nth { a: 2, b: -1 }));
        assert_eq!(Nth::parse("+n"), Some(Nth { a: 1, b: 0 }));
        assert_eq!(Nth::parse("2 n"), None);
        assert_eq!(Nth::parse("2n+-1"), None);
        assert_eq!(Nth::parse("n2"), None);
    }

    #[test]
    fn matches_indices() {
        let f = Nth { a: -1, b: 3 };
        assert!(f.matches(1) && f.matches(3) && !f.matches(4));
        let g = Nth { a: 2, b: 0 };
        assert!(g.matches(2) && !g.matches(1));
    }
}
