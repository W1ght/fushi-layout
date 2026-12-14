//! 属性值插值（CSS Values 4 §3「Combining Values」、Web Animations 1 §5.3）。
//!
//! 输入、输出都是声明值字符串：插值结果重新交给级联的 `apply_declaration` 求计算值，
//! 不另建一套计算值类型。机制按值的结构分派：
//! - 数值 / 长度 / 百分比 / 角度 / 时间：同单位逐分量线性插值；单位不同（`px` 对 `em`、长度对百分比）
//!   输出 `calc()` 组合；绝对单位与角度、时间先换算到同一单位；
//! - 颜色：sRGB 预乘 alpha 插值（CSS Color 4 §12.3 的旧式颜色插值）；`currentcolor` 取元素当前颜色；
//! - 变换列表：`none` 换成对方函数的恒等形式、短列表补恒等函数，逐对按基元插值；第一对基元不同之后的部分
//!   改走 2D 矩阵分解插值（CSS Transforms 1 §unmatrix）；
//! - 滤镜列表：同名函数逐对插值，短列表 / `none` 用各函数的插值初值补齐（Filter Effects 1 §11）；
//! - 阴影列表：归一成「inset? x y blur spread color」，短列表补透明零阴影；
//! - 其余值按记号结构逐项配对（同名函数递归、关键字须相同、分隔符须相同）。
//!
//! 结构对不上的返回 `None`，由调用方按离散动画（进度 < 0.5 取起点，否则取终点）处理。

use super::super::{parse_color, split_top_level, split_top_level_ws};

/// 插值时需要的元素上下文。
#[derive(Debug, Clone, Copy)]
pub struct Context {
    /// 元素当前的 `color`（解析 `currentcolor`）。
    pub current_color: [u8; 4],
}

/// 记号结构的一项。
#[derive(Debug, Clone, PartialEq)]
enum Item {
    /// 数值与单位（小写；`""` 为纯数，`"%"` 为百分比）。
    Num(f64, String),
    /// 非预乘 RGBA（通道 0–255，alpha 0–1）。
    Color([f64; 4]),
    Word(String),
    Func(String, Vec<Item>),
    Sep(u8),
}

/// 按属性插值；`None` 表示不可插值（离散）。
pub fn interpolate(prop: &str, from: &str, to: &str, p: f64, cx: Context) -> Option<String> {
    let (from, to) = (from.trim(), to.trim());
    match prop {
        "transform" => return transform::interpolate(from, to, p, cx),
        "filter" | "backdrop-filter" => return filter::interpolate(from, to, p, cx),
        "box-shadow" | "text-shadow" => {
            return shadow::interpolate(from, to, p, cx, prop == "box-shadow")
        }
        "translate" | "scale" | "rotate" => return individual_transform(prop, from, to, p, cx),
        _ => {}
    }
    let a = parse_items(from, cx)?;
    let b = parse_items(to, cx)?;
    let mut out = String::new();
    write_pair_list(&a, &b, p, &mut out)?;
    let out = match prop {
        // 整数类属性四舍五入（半数朝正无穷，Web Animations 1 §5.3.1）。
        "z-index" | "order" | "column-count" | "orphans" | "widows" => {
            let v = parse_items(&out, cx)?;
            match v.as_slice() {
                [Item::Num(n, u)] if u.is_empty() => fmt_num((n + 0.5).floor()),
                _ => return None,
            }
        }
        _ => out,
    };
    Some(out)
}

/// 两列记号逐项配对插值，写到 `out`。
fn write_pair_list(a: &[Item], b: &[Item], p: f64, out: &mut String) -> Option<()> {
    if a.len() != b.len() {
        return None;
    }
    let mut first = true;
    for (x, y) in a.iter().zip(b) {
        match (x, y) {
            (Item::Sep(s), Item::Sep(t)) if s == t => {
                out.push(char::from(*s));
                out.push(' ');
                first = true;
                continue;
            }
            (Item::Sep(_), _) | (_, Item::Sep(_)) => return None,
            _ => {}
        }
        if !first {
            out.push(' ');
        }
        first = false;
        write_pair(x, y, p, out)?;
    }
    Some(())
}

fn write_pair(x: &Item, y: &Item, p: f64, out: &mut String) -> Option<()> {
    match (x, y) {
        (Item::Num(..), Item::Num(..)) => out.push_str(&lerp_dimension(x, y, p)?),
        (Item::Color(c), Item::Color(d)) => out.push_str(&fmt_color(lerp_color(*c, *d, p))),
        (Item::Word(s), Item::Word(t)) if s == t => out.push_str(s),
        (Item::Func(f, fa), Item::Func(g, ga)) if f == g => {
            out.push_str(f);
            out.push('(');
            write_pair_list(fa, ga, p, out)?;
            out.push(')');
        }
        // 数值与 calc() 混合：整体组成线性组合交给 calc() 求值。
        (Item::Num(..) | Item::Func(..), Item::Num(..) | Item::Func(..))
            if is_calc_operand(x) && is_calc_operand(y) =>
        {
            out.push_str(&format!(
                "calc(({}) * {} + ({}) * {})",
                item_text(x),
                fmt_num(1.0 - p),
                item_text(y),
                fmt_num(p)
            ));
        }
        _ => return None,
    }
    Some(())
}

fn is_calc_operand(item: &Item) -> bool {
    match item {
        Item::Num(_, u) => !u.is_empty(),
        Item::Func(f, _) => matches!(f.as_str(), "calc" | "min" | "max" | "clamp"),
        _ => false,
    }
}

/// 两个带单位数值的插值。
fn lerp_dimension(x: &Item, y: &Item, p: f64) -> Option<String> {
    let (Item::Num(a, ua), Item::Num(b, ub)) = (x, y) else {
        return None;
    };
    let lerp = |a: f64, b: f64| a + (b - a) * p;
    if ua == ub {
        return Some(format!("{}{ua}", fmt_num(lerp(*a, *b))));
    }
    // 无单位 0 视作对方单位的 0（长度、角度）。
    if ua.is_empty() && *a == 0.0 && !ub.is_empty() && ub != "%" {
        return Some(format!("{}{ub}", fmt_num(lerp(0.0, *b))));
    }
    if ub.is_empty() && *b == 0.0 && !ua.is_empty() && ua != "%" {
        return Some(format!("{}{ua}", fmt_num(lerp(*a, 0.0))));
    }
    // 同一类单位换算到规范单位。
    if let (Some((ca, ka)), Some((cb, kb))) = (canonical(ua), canonical(ub)) {
        if ka == kb {
            return Some(format!("{}{ka}", fmt_num(lerp(a * ca, b * cb))));
        }
    }
    // 长度与百分比、相对长度之间：线性组合交给 calc()。
    if is_length_unit(ua) && is_length_unit(ub) {
        return Some(format!(
            "calc({}{ua} + {}{ub})",
            fmt_num(a * (1.0 - p)),
            fmt_num(b * p)
        ));
    }
    None
}

/// 绝对单位与角度、时间换算到规范单位：返回（系数，规范单位）。
fn canonical(unit: &str) -> Option<(f64, &'static str)> {
    Some(match unit {
        "px" => (1.0, "px"),
        "in" => (96.0, "px"),
        "cm" => (96.0 / 2.54, "px"),
        "mm" => (96.0 / 25.4, "px"),
        "q" => (96.0 / 101.6, "px"),
        "pt" => (96.0 / 72.0, "px"),
        "pc" => (16.0, "px"),
        "deg" => (1.0, "deg"),
        "rad" => (180.0 / core::f64::consts::PI, "deg"),
        "grad" => (0.9, "deg"),
        "turn" => (360.0, "deg"),
        "ms" => (1.0, "ms"),
        "s" => (1000.0, "ms"),
        _ => return None,
    })
}

fn is_length_unit(unit: &str) -> bool {
    matches!(
        unit,
        "px" | "in"
            | "cm"
            | "mm"
            | "q"
            | "pt"
            | "pc"
            | "em"
            | "rem"
            | "ex"
            | "ch"
            | "lh"
            | "rlh"
            | "vw"
            | "vh"
            | "vmin"
            | "vmax"
            | "%"
    )
}

/// 预乘 alpha 插值（结果为非预乘）。
fn lerp_color(c: [f64; 4], d: [f64; 4], p: f64) -> [f64; 4] {
    let alpha = c[3] + (d[3] - c[3]) * p;
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha == 0.0 {
        return [0.0; 4];
    }
    let channel = |x: f64, y: f64| {
        let a = x * c[3];
        let b = y * d[3];
        ((a + (b - a) * p) / alpha).clamp(0.0, 255.0)
    };
    [
        channel(c[0], d[0]),
        channel(c[1], d[1]),
        channel(c[2], d[2]),
        alpha,
    ]
}

fn fmt_color(c: [f64; 4]) -> String {
    format!(
        "rgba({}, {}, {}, {})",
        fmt_num(c[0]),
        fmt_num(c[1]),
        fmt_num(c[2]),
        fmt_num(c[3])
    )
}

/// 数值格式：去掉浮点尾差（保留 6 位小数），不用指数记法。
pub(super) fn fmt_num(v: f64) -> String {
    let r = (v * 1e6).round() / 1e6;
    let r = if r == 0.0 { 0.0 } else { r };
    format!("{r}")
}

fn item_text(item: &Item) -> String {
    let mut out = String::new();
    write_item(item, &mut out);
    out
}

fn write_item(item: &Item, out: &mut String) {
    match item {
        Item::Num(v, u) => {
            out.push_str(&fmt_num(*v));
            out.push_str(u);
        }
        Item::Color(c) => out.push_str(&fmt_color(*c)),
        Item::Word(w) => out.push_str(w),
        Item::Func(f, args) => {
            out.push_str(f);
            out.push('(');
            let mut first = true;
            for a in args {
                if let Item::Sep(s) = a {
                    out.push(char::from(*s));
                    out.push(' ');
                    first = true;
                    continue;
                }
                if !first {
                    out.push(' ');
                }
                first = false;
                write_item(a, out);
            }
            out.push(')');
        }
        Item::Sep(s) => out.push(char::from(*s)),
    }
}

/// 把声明值拆成记号结构；含无法识别的记号（引号串、`!` 等）返回 `None`。
fn parse_items(raw: &str, cx: Context) -> Option<Vec<Item>> {
    let mut items = Vec::new();
    for group in split_separators(raw) {
        match group {
            Piece::Sep(s) => items.push(Item::Sep(s)),
            Piece::Text(text) => {
                for tok in split_top_level_ws(text) {
                    items.push(parse_token(tok, cx)?);
                }
            }
        }
    }
    Some(items)
}

enum Piece<'a> {
    Text(&'a str),
    Sep(u8),
}

/// 按顶层 `,` 与 `/` 切开，保留分隔符。
fn split_separators(raw: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' | b'/' if depth == 0 => {
                out.push(Piece::Text(&raw[start..i]));
                out.push(Piece::Sep(b));
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(Piece::Text(&raw[start..]));
    out
}

fn parse_token(tok: &str, cx: Context) -> Option<Item> {
    let lower = tok.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower == "currentcolor" {
        return Some(Item::Color(color_f64(cx.current_color)));
    }
    if let Some(open) = lower.find('(') {
        if !lower.ends_with(')') {
            return None;
        }
        let name = lower[..open].to_owned();
        if matches!(
            name.as_str(),
            "rgb" | "rgba" | "hsl" | "hsla" | "hwb" | "lab" | "lch" | "oklab" | "oklch" | "color"
        ) {
            return parse_color(&lower).map(|c| Item::Color(color_f64(c)));
        }
        if name == "url" || name == "var" || name == "env" || name == "attr" {
            return Some(Item::Word(lower));
        }
        let inner = &lower[open + 1..lower.len() - 1];
        return Some(Item::Func(name, parse_items(inner, cx)?));
    }
    // calc() 里的运算符按关键字配对（结构相同的两个 calc() 才逐项插值）。
    if matches!(lower.as_str(), "+" | "-" | "*") {
        return Some(Item::Word(lower));
    }
    if lower.starts_with('"') || lower.starts_with('\'') {
        return Some(Item::Word(tok.trim().to_owned()));
    }
    if let Some(num) = parse_dimension(&lower) {
        return Some(num);
    }
    if lower.starts_with('#') {
        return parse_color(&lower).map(|c| Item::Color(color_f64(c)));
    }
    if lower
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        if let Some(c) = parse_color(&lower) {
            return Some(Item::Color(color_f64(c)));
        }
        return Some(Item::Word(lower));
    }
    None
}

fn parse_dimension(s: &str) -> Option<Item> {
    // 数值前缀：[符号] 数字 [. 数字] [e [符号] 数字]；`1em` 的 `e` 后不是数字，属于单位。
    let bytes = s.as_bytes();
    let digits = |mut i: usize| {
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        i
    };
    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let int_end = digits(end);
    let mut seen_digit = int_end > end;
    end = int_end;
    if bytes.get(end) == Some(&b'.') {
        let frac_end = digits(end + 1);
        if frac_end > end + 1 {
            seen_digit = true;
            end = frac_end;
        }
    }
    if !seen_digit {
        return None;
    }
    if bytes.get(end) == Some(&b'e') {
        let mut k = end + 1;
        if matches!(bytes.get(k), Some(b'+' | b'-')) {
            k += 1;
        }
        let exp_end = digits(k);
        if exp_end > k {
            end = exp_end;
        }
    }
    let value: f64 = s[..end].parse().ok().filter(|v: &f64| v.is_finite())?;
    let unit = &s[end..];
    if !unit.is_empty() && unit != "%" && !unit.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    Some(Item::Num(value, unit.to_owned()))
}

fn color_f64(c: [u8; 4]) -> [f64; 4] {
    [
        f64::from(c[0]),
        f64::from(c[1]),
        f64::from(c[2]),
        f64::from(c[3]) / 255.0,
    ]
}

/// 独立变换属性 `translate` / `scale` / `rotate`（CSS Transforms 2 §4）：缺省分量补齐后逐分量插值。
fn individual_transform(prop: &str, from: &str, to: &str, p: f64, cx: Context) -> Option<String> {
    let expand = |raw: &str| -> Option<Vec<Item>> {
        if raw.eq_ignore_ascii_case("none") {
            return Some(match prop {
                "translate" => vec![Item::Num(0.0, "px".into()), Item::Num(0.0, "px".into())],
                "scale" => vec![Item::Num(1.0, String::new()), Item::Num(1.0, String::new())],
                _ => vec![Item::Num(0.0, "deg".into())],
            });
        }
        let mut items = parse_items(raw, cx)?;
        match prop {
            "translate" if items.len() == 1 => items.push(Item::Num(0.0, "px".into())),
            "scale" if items.len() == 1 => items.push(items[0].clone()),
            _ => {}
        }
        Some(items)
    };
    let a = expand(from)?;
    let b = expand(to)?;
    let mut out = String::new();
    write_pair_list(&a, &b, p, &mut out)?;
    Some(out)
}

mod transform {
    //! 变换函数列表插值（CSS Transforms 1 §9 / Transforms 2 §12）。
    use super::{fmt_num, lerp_dimension, parse_items, Context, Item};
    use crate::style::split_top_level_ws;

    #[derive(Debug, Clone, PartialEq)]
    enum Op {
        Translate(Item, Item),
        Scale(f64, f64),
        Rotate(f64),
        Skew(f64, f64),
        Matrix([f64; 6]),
    }

    impl Op {
        fn identity(&self) -> Op {
            match self {
                Op::Translate(..) => Op::Translate(px(0.0), px(0.0)),
                Op::Scale(..) => Op::Scale(1.0, 1.0),
                Op::Rotate(_) => Op::Rotate(0.0),
                Op::Skew(..) => Op::Skew(0.0, 0.0),
                Op::Matrix(_) => Op::Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
            }
        }

        fn same_primitive(&self, other: &Op) -> bool {
            core::mem::discriminant(self) == core::mem::discriminant(other)
                && !matches!(self, Op::Matrix(_))
        }

        /// 2D 矩阵 `[a, b, c, d, e, f]`；含相对长度或百分比的平移无法在这里求值。
        fn matrix(&self) -> Option<[f64; 6]> {
            Some(match self {
                Op::Translate(x, y) => [1.0, 0.0, 0.0, 1.0, abs_px(x)?, abs_px(y)?],
                Op::Scale(sx, sy) => [*sx, 0.0, 0.0, *sy, 0.0, 0.0],
                Op::Rotate(deg) => {
                    let (s, c) = libm::sincos(deg.to_radians());
                    [c, s, -s, c, 0.0, 0.0]
                }
                Op::Skew(ax, ay) => [
                    1.0,
                    libm::tan(ay.to_radians()),
                    libm::tan(ax.to_radians()),
                    1.0,
                    0.0,
                    0.0,
                ],
                Op::Matrix(m) => *m,
            })
        }

        fn text(&self) -> String {
            match self {
                Op::Translate(x, y) => format!(
                    "translate({}, {})",
                    super::item_text(x),
                    super::item_text(y)
                ),
                Op::Scale(x, y) => format!("scale({}, {})", fmt_num(*x), fmt_num(*y)),
                Op::Rotate(a) => format!("rotate({}deg)", fmt_num(*a)),
                Op::Skew(x, y) => format!("skew({}deg, {}deg)", fmt_num(*x), fmt_num(*y)),
                Op::Matrix(m) => matrix_text(m),
            }
        }
    }

    fn px(v: f64) -> Item {
        Item::Num(v, "px".into())
    }

    fn abs_px(item: &Item) -> Option<f64> {
        match item {
            Item::Num(v, u) if u == "px" || (u.is_empty() && *v == 0.0) => Some(*v),
            _ => None,
        }
    }

    fn matrix_text(m: &[f64; 6]) -> String {
        format!(
            "matrix({}, {}, {}, {}, {}, {})",
            fmt_num(m[0]),
            fmt_num(m[1]),
            fmt_num(m[2]),
            fmt_num(m[3]),
            fmt_num(m[4]),
            fmt_num(m[5])
        )
    }

    fn angle(item: &Item) -> Option<f64> {
        match item {
            Item::Num(v, u) => Some(match u.as_str() {
                "deg" => *v,
                "rad" => v.to_degrees(),
                "grad" => v * 0.9,
                "turn" => v * 360.0,
                "" if *v == 0.0 => 0.0,
                _ => return None,
            }),
            _ => None,
        }
    }

    fn number(item: &Item) -> Option<f64> {
        match item {
            Item::Num(v, u) if u.is_empty() => Some(*v),
            Item::Num(v, u) if u == "%" => Some(v / 100.0),
            _ => None,
        }
    }

    fn parse(raw: &str, cx: Context) -> Option<Vec<Op>> {
        if raw.eq_ignore_ascii_case("none") {
            return Some(Vec::new());
        }
        let mut ops = Vec::new();
        for tok in split_top_level_ws(raw) {
            let items = parse_items(tok, cx)?;
            let [Item::Func(name, args)] = items.as_slice() else {
                return None;
            };
            let args: Vec<&Item> = args.iter().filter(|a| !matches!(a, Item::Sep(_))).collect();
            let op = match (name.as_str(), args.as_slice()) {
                ("translate", [x]) => Op::Translate((*x).clone(), px(0.0)),
                ("translate", [x, y]) => Op::Translate((*x).clone(), (*y).clone()),
                ("translatex", [x]) => Op::Translate((*x).clone(), px(0.0)),
                ("translatey", [y]) => Op::Translate(px(0.0), (*y).clone()),
                ("scale", [s]) => {
                    let s = number(s)?;
                    Op::Scale(s, s)
                }
                ("scale", [x, y]) => Op::Scale(number(x)?, number(y)?),
                ("scalex", [x]) => Op::Scale(number(x)?, 1.0),
                ("scaley", [y]) => Op::Scale(1.0, number(y)?),
                ("rotate" | "rotatez", [a]) => Op::Rotate(angle(a)?),
                ("skew", [x]) => Op::Skew(angle(x)?, 0.0),
                ("skew", [x, y]) => Op::Skew(angle(x)?, angle(y)?),
                ("skewx", [x]) => Op::Skew(angle(x)?, 0.0),
                ("skewy", [y]) => Op::Skew(0.0, angle(y)?),
                ("matrix", [a, b, c, d, e, f]) => Op::Matrix([
                    number(a)?,
                    number(b)?,
                    number(c)?,
                    number(d)?,
                    abs_px(e).or_else(|| number(e))?,
                    abs_px(f).or_else(|| number(f))?,
                ]),
                _ => return None,
            };
            ops.push(op);
        }
        Some(ops)
    }

    pub(super) fn interpolate(from: &str, to: &str, p: f64, cx: Context) -> Option<String> {
        let mut a = parse(from, cx)?;
        let mut b = parse(to, cx)?;
        if a.is_empty() && b.is_empty() {
            return Some("none".into());
        }
        // 短列表（含 none）补上对方函数的恒等形式。
        while a.len() < b.len() {
            a.push(b[a.len()].identity());
        }
        while b.len() < a.len() {
            b.push(a[b.len()].identity());
        }
        let split = a
            .iter()
            .zip(&b)
            .position(|(x, y)| !x.same_primitive(y))
            .unwrap_or(a.len());
        let mut parts: Vec<String> = Vec::new();
        for (x, y) in a[..split].iter().zip(&b[..split]) {
            parts.push(lerp_op(x, y, p)?.text());
        }
        if split < a.len() {
            let ma = compose(&a[split..])?;
            let mb = compose(&b[split..])?;
            parts.push(matrix_text(&lerp_matrix(ma, mb, p)));
        }
        Some(parts.join(" "))
    }

    fn lerp_op(x: &Op, y: &Op, p: f64) -> Option<Op> {
        let l = |a: f64, b: f64| a + (b - a) * p;
        Some(match (x, y) {
            (Op::Translate(ax, ay), Op::Translate(bx, by)) => {
                let tx = lerp_dimension(ax, bx, p)?;
                let ty = lerp_dimension(ay, by, p)?;
                Op::Translate(Item::Word(tx), Item::Word(ty))
            }
            (Op::Scale(a, b), Op::Scale(c, d)) => Op::Scale(l(*a, *c), l(*b, *d)),
            (Op::Rotate(a), Op::Rotate(b)) => Op::Rotate(l(*a, *b)),
            (Op::Skew(a, b), Op::Skew(c, d)) => Op::Skew(l(*a, *c), l(*b, *d)),
            _ => return None,
        })
    }

    fn multiply(m: [f64; 6], n: [f64; 6]) -> [f64; 6] {
        [
            m[0] * n[0] + m[2] * n[1],
            m[1] * n[0] + m[3] * n[1],
            m[0] * n[2] + m[2] * n[3],
            m[1] * n[2] + m[3] * n[3],
            m[0] * n[4] + m[2] * n[5] + m[4],
            m[1] * n[4] + m[3] * n[5] + m[5],
        ]
    }

    fn compose(ops: &[Op]) -> Option<[f64; 6]> {
        let mut m = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        for op in ops {
            m = multiply(m, op.matrix()?);
        }
        Some(m)
    }

    /// CSS Transforms 1 §unmatrix 的 2D 分解：平移、缩放、角度（度）与残余 2×2。
    struct Decomposed {
        translate: [f64; 2],
        scale: [f64; 2],
        angle: f64,
        m: [f64; 4],
    }

    fn decompose(m: [f64; 6]) -> Decomposed {
        let (mut r0x, mut r0y, mut r1x, mut r1y) = (m[0], m[1], m[2], m[3]);
        let mut scale = [
            libm::sqrt(r0x * r0x + r0y * r0y),
            libm::sqrt(r1x * r1x + r1y * r1y),
        ];
        let det = r0x * r1y - r0y * r1x;
        if det < 0.0 {
            if r0x < r1y {
                scale[0] = -scale[0];
            } else {
                scale[1] = -scale[1];
            }
        }
        if scale[0] != 0.0 {
            r0x /= scale[0];
            r0y /= scale[0];
        }
        if scale[1] != 0.0 {
            r1x /= scale[1];
            r1y /= scale[1];
        }
        let angle = libm::atan2(r0y, r0x);
        if angle != 0.0 {
            let (sn, cs) = (-r0y, r0x);
            let (m11, m12, m21, m22) = (r0x, r0y, r1x, r1y);
            r0x = cs * m11 + sn * m21;
            r0y = cs * m12 + sn * m22;
            r1x = -sn * m11 + cs * m21;
            r1y = -sn * m12 + cs * m22;
        }
        Decomposed {
            translate: [m[4], m[5]],
            scale,
            angle: angle.to_degrees(),
            m: [r0x, r0y, r1x, r1y],
        }
    }

    fn lerp_matrix(a: [f64; 6], b: [f64; 6], p: f64) -> [f64; 6] {
        let mut da = decompose(a);
        let mut db = decompose(b);
        // 一边在 x、另一边在 y 上翻转时，改成旋转 180° 表示，避免缩放穿过 0。
        if (da.scale[0] < 0.0 && db.scale[1] < 0.0) || (da.scale[1] < 0.0 && db.scale[0] < 0.0) {
            da.scale = [-da.scale[0], -da.scale[1]];
            da.angle += if da.angle < 0.0 { 180.0 } else { -180.0 };
        }
        // 不绕远路旋转。
        if da.angle == 0.0 {
            da.angle = 360.0;
        }
        if db.angle == 0.0 {
            db.angle = 360.0;
        }
        if (da.angle - db.angle).abs() > 180.0 {
            if da.angle > db.angle {
                da.angle -= 360.0;
            } else {
                db.angle -= 360.0;
            }
        }
        let l = |x: f64, y: f64| x + (y - x) * p;
        let t = [
            l(da.translate[0], db.translate[0]),
            l(da.translate[1], db.translate[1]),
        ];
        let s = [l(da.scale[0], db.scale[0]), l(da.scale[1], db.scale[1])];
        let angle = l(da.angle, db.angle);
        let k = [
            l(da.m[0], db.m[0]),
            l(da.m[1], db.m[1]),
            l(da.m[2], db.m[2]),
            l(da.m[3], db.m[3]),
        ];
        // 重组：平移 × 旋转 × 残余 × 缩放（列向量约定）。
        let (sn, cs) = libm::sincos(angle.to_radians());
        let mut out = [1.0, 0.0, 0.0, 1.0, t[0], t[1]];
        out = multiply(out, [cs, sn, -sn, cs, 0.0, 0.0]);
        out = multiply(out, [k[0], k[1], k[2], k[3], 0.0, 0.0]);
        multiply(out, [s[0], 0.0, 0.0, s[1], 0.0, 0.0])
    }
}

mod filter {
    //! 滤镜函数列表插值（Filter Effects 1 §11）。
    use super::{fmt_num, shadow, Context};

    #[derive(Debug, Clone)]
    struct Func {
        name: String,
        arg: String,
    }

    fn parse(raw: &str) -> Option<Vec<Func>> {
        let lower = raw.trim().to_ascii_lowercase();
        if lower == "none" {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        let mut s = lower.as_str();
        while !s.is_empty() {
            let open = s.find('(')?;
            let name = s[..open].trim().to_owned();
            let mut depth = 0;
            let mut close = None;
            for (i, ch) in s[open..].char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(open + i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let close = close?;
            out.push(Func {
                name,
                arg: s[open + 1..close].trim().to_owned(),
            });
            s = s[close + 1..].trim_start();
        }
        Some(out)
    }

    /// 插值用的初值（列表补齐用）。
    fn initial(name: &str) -> Option<&'static str> {
        Some(match name {
            "blur" => "0px",
            "brightness" | "contrast" | "opacity" | "saturate" => "1",
            "grayscale" | "invert" | "sepia" => "0",
            "hue-rotate" => "0deg",
            "drop-shadow" => "0px 0px 0px transparent",
            _ => return None,
        })
    }

    /// 函数参数省略时的取值。
    fn omitted(name: &str) -> &'static str {
        match name {
            "blur" => "0px",
            "hue-rotate" => "0deg",
            _ => "1",
        }
    }

    fn amount(arg: &str) -> Option<f64> {
        if let Some(pct) = arg.strip_suffix('%') {
            return pct.trim().parse::<f64>().ok().map(|v| v / 100.0);
        }
        arg.parse::<f64>().ok()
    }

    fn lerp_func(name: &str, a: &str, b: &str, p: f64, cx: Context) -> Option<String> {
        let a = if a.is_empty() { omitted(name) } else { a };
        let b = if b.is_empty() { omitted(name) } else { b };
        let value = match name {
            "blur" | "hue-rotate" => super::interpolate("width", a, b, p, cx)?,
            "drop-shadow" => shadow::interpolate(a, b, p, cx, false)?,
            "brightness" | "contrast" | "opacity" | "saturate" | "grayscale" | "invert"
            | "sepia" => {
                let (x, y) = (amount(a)?, amount(b)?);
                let mut v = x + (y - x) * p;
                if matches!(name, "opacity" | "grayscale" | "invert" | "sepia") {
                    v = v.clamp(0.0, 1.0);
                }
                fmt_num(v.max(0.0))
            }
            _ => return None,
        };
        Some(format!("{name}({value})"))
    }

    pub(super) fn interpolate(from: &str, to: &str, p: f64, cx: Context) -> Option<String> {
        let a = parse(from)?;
        let b = parse(to)?;
        if a.is_empty() && b.is_empty() {
            return Some("none".into());
        }
        let n = a.len().max(b.len());
        let mut parts = Vec::new();
        for i in 0..n {
            let (fa, fb) = match (a.get(i), b.get(i)) {
                (Some(x), Some(y)) if x.name == y.name => (x.clone(), y.clone()),
                (Some(x), None) => (
                    x.clone(),
                    Func {
                        name: x.name.clone(),
                        arg: initial(&x.name)?.into(),
                    },
                ),
                (None, Some(y)) => (
                    Func {
                        name: y.name.clone(),
                        arg: initial(&y.name)?.into(),
                    },
                    y.clone(),
                ),
                _ => return None,
            };
            parts.push(lerp_func(&fa.name, &fa.arg, &fb.arg, p, cx)?);
        }
        Some(parts.join(" "))
    }
}

pub(super) mod shadow {
    //! 阴影列表插值（CSS Backgrounds 3 §7.2）。
    use super::{color_f64, fmt_color, lerp_color, lerp_dimension, parse_token, Context, Item};
    use crate::style::{split_top_level, split_top_level_ws};

    #[derive(Debug, Clone)]
    struct Shadow {
        inset: bool,
        lengths: [Item; 4],
        color: [f64; 4],
    }

    fn zero() -> Item {
        Item::Num(0.0, "px".into())
    }

    fn parse(raw: &str, cx: Context) -> Option<Vec<Shadow>> {
        if raw.trim().eq_ignore_ascii_case("none") {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        for part in split_top_level(raw, b',') {
            let mut inset = false;
            let mut color = None;
            let mut lengths: Vec<Item> = Vec::new();
            for tok in split_top_level_ws(part) {
                if tok.eq_ignore_ascii_case("inset") {
                    inset = true;
                    continue;
                }
                match parse_token(tok, cx)? {
                    Item::Color(c) => color = Some(c),
                    n @ Item::Num(..) => lengths.push(n),
                    _ => return None,
                }
            }
            if !(2..=4).contains(&lengths.len()) {
                return None;
            }
            while lengths.len() < 4 {
                lengths.push(zero());
            }
            let lengths: [Item; 4] = lengths.try_into().ok()?;
            out.push(Shadow {
                inset,
                lengths,
                color: color.unwrap_or_else(|| color_f64(cx.current_color)),
            });
        }
        Some(out)
    }

    pub(in super::super) fn interpolate(
        from: &str,
        to: &str,
        p: f64,
        cx: Context,
        spread: bool,
    ) -> Option<String> {
        let a = parse(from, cx)?;
        let b = parse(to, cx)?;
        if a.is_empty() && b.is_empty() {
            return Some("none".into());
        }
        let blank = |s: &Shadow| Shadow {
            inset: s.inset,
            lengths: [zero(), zero(), zero(), zero()],
            color: [0.0; 4],
        };
        let n = a.len().max(b.len());
        let mut parts = Vec::new();
        for i in 0..n {
            let (x, y) = match (a.get(i), b.get(i)) {
                (Some(x), Some(y)) => (x.clone(), y.clone()),
                (Some(x), None) => (x.clone(), blank(x)),
                (None, Some(y)) => (blank(y), y.clone()),
                (None, None) => return None,
            };
            if x.inset != y.inset {
                return None;
            }
            let count = if spread { 4 } else { 3 };
            let mut text = String::new();
            if x.inset {
                text.push_str("inset ");
            }
            for k in 0..count {
                text.push_str(&lerp_dimension(&x.lengths[k], &y.lengths[k], p)?);
                text.push(' ');
            }
            text.push_str(&fmt_color(lerp_color(x.color, y.color, p)));
            parts.push(text);
        }
        Some(parts.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CX: Context = Context {
        current_color: [0, 0, 0, 255],
    };

    #[test]
    fn numbers_lengths_and_mixed_units() {
        assert_eq!(interpolate("opacity", "0", "1", 0.25, CX).unwrap(), "0.25");
        assert_eq!(
            interpolate("width", "10px", "20px", 0.5, CX).unwrap(),
            "15px"
        );
        assert_eq!(interpolate("width", "0", "20px", 0.5, CX).unwrap(), "10px");
        assert_eq!(
            interpolate("width", "10px", "50%", 0.5, CX).unwrap(),
            "calc(5px + 25%)"
        );
        assert_eq!(
            interpolate("margin", "0 10px", "10px 20px", 0.5, CX).unwrap(),
            "5px 15px"
        );
        assert!(interpolate("width", "auto", "20px", 0.5, CX).is_none());
        assert_eq!(interpolate("z-index", "1", "4", 0.5, CX).unwrap(), "3");
    }

    #[test]
    fn colors_premultiplied() {
        assert_eq!(
            interpolate("color", "red", "blue", 0.5, CX).unwrap(),
            "rgba(127.5, 0, 127.5, 1)"
        );
        assert_eq!(
            interpolate("background-color", "transparent", "rgb(0, 0, 255)", 0.5, CX).unwrap(),
            "rgba(0, 0, 255, 0.5)"
        );
    }

    #[test]
    fn transform_lists() {
        assert_eq!(
            interpolate("transform", "none", "translateX(100px)", 0.25, CX).unwrap(),
            "translate(25px, 0px)"
        );
        assert_eq!(
            interpolate(
                "transform",
                "rotate(0deg) scale(1)",
                "rotate(1turn) scale(3)",
                0.5,
                CX
            )
            .unwrap(),
            "rotate(180deg) scale(2, 2)"
        );
        assert!(interpolate("transform", "translateX(10%)", "rotate(45deg)", 0.5, CX).is_none());
        let m = interpolate("transform", "scale(2)", "rotate(90deg)", 0.0, CX).unwrap();
        assert!(m.starts_with("matrix("), "{m}");
    }

    #[test]
    fn filters_and_shadows() {
        assert_eq!(
            interpolate("filter", "none", "blur(10px) grayscale(1)", 0.5, CX).unwrap(),
            "blur(5px) grayscale(0.5)"
        );
        assert_eq!(
            interpolate("box-shadow", "none", "2px 4px red", 0.5, CX).unwrap(),
            "1px 2px 0px 0px rgba(255, 0, 0, 0.5)"
        );
    }
}
