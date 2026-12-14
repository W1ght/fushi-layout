//! 视口宽高媒体特性。不同条件按逗号取并集；同一查询内及嵌套规则取交集。
use super::{split_top_level, split_top_level_ws};

fn test(feature: &str, width: f64, height: f64) -> bool {
    let Some((name, value)) = feature
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .and_then(|s| s.split_once(':'))
    else {
        return false;
    };
    let v = value.trim();
    let length = if let Some(px) = v.strip_suffix("px") {
        px.parse::<f64>().ok()
    } else if let Some(em) = v.strip_suffix("rem").or_else(|| v.strip_suffix("em")) {
        em.parse::<f64>().ok().map(|x| x * 16.)
    } else if v == "0" {
        Some(0.)
    } else {
        None
    };
    let Some(n) = length.filter(|v| v.is_finite()) else {
        return false;
    };
    match name.trim() {
        "min-width" => width >= n,
        "max-width" => width <= n,
        "width" => width == n,
        "min-height" => height >= n,
        "max-height" => height <= n,
        "height" => height == n,
        _ => false,
    }
}

pub(super) fn matches(query: &str, width: f64, height: f64) -> bool {
    split_top_level(query, b',').iter().any(|q| {
        let tokens = split_top_level_ws(q);
        let mut args = tokens.as_slice();
        if let ["only", rest @ ..] = args {
            args = rest
        }
        if args.is_empty() || args.len() % 2 == 0 {
            return false;
        }
        args.iter().enumerate().all(|(i, &v)| {
            if i % 2 == 1 {
                return v == "and";
            }
            (i == 0 && matches!(v, "screen" | "all")) || test(v, width, height)
        })
    })
}
