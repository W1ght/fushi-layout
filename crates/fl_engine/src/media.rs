//! 视口宽高与配色偏好媒体特性。不同条件按逗号取并集；同一查询内及嵌套规则取交集。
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
    // 参考端 Chrome 不模拟用户偏好：浅色、无强制颜色（Media Queries 5 §11、§12）。
    // 矩阵的深色主题只注入 `color-scheme`，不改变 `prefers-color-scheme`。
    match name.trim() {
        "prefers-color-scheme" => return v == "light",
        "forced-colors" => return v == "none",
        _ => {}
    }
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
