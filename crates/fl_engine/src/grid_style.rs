//! 横排网格的显式列轨道。把百分比保留到包含块宽度已知时再解析。
use super::{eval_length_px, split_top_level, split_top_level_ws, LengthContext};

#[derive(Clone, Debug, Default)]
pub(crate) struct Grid {
    pub active: bool,
    pub columns: Vec<Track>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Track {
    Auto,
    MinContent,
    MaxContent,
    Px(f64),
    Percent(f64),
    Fraction { factor: f64, min: Option<f64> },
}

fn scalar(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x >= 0.)
}

fn length(value: &str, ctx: LengthContext) -> Option<f64> {
    if value.parse::<f64>().is_ok_and(|x| x != 0.) {
        return None;
    }
    eval_length_px(value, ctx).filter(|x| x.is_finite() && *x >= 0.)
}

fn track(value: &str, ctx: LengthContext) -> Option<Track> {
    match value {
        "auto" => Some(Track::Auto),
        "min-content" => Some(Track::MinContent),
        "max-content" => Some(Track::MaxContent),
        _ => {
            if let Some(n) = value.strip_suffix("fr") {
                return Some(Track::Fraction {
                    factor: scalar(n)?,
                    min: None,
                });
            }
            if let Some(n) = value.strip_suffix('%') {
                return Some(Track::Percent(scalar(n)? / 100.));
            }
            if let Some(pair) = value
                .strip_prefix("minmax(")
                .and_then(|s| s.strip_suffix(')'))
            {
                let args = split_top_level(pair, b',');
                let [min, max] = args.as_slice() else {
                    return None;
                };
                let min = match min.trim() {
                    "auto" => None,
                    v => Some(length(v, ctx)?),
                };
                return Some(Track::Fraction {
                    factor: scalar(max.trim().strip_suffix("fr")?)?,
                    min,
                });
            }
            Some(Track::Px(length(value, ctx)?))
        }
    }
}

pub(crate) fn parse(value: &str, ctx: LengthContext) -> Option<Vec<Track>> {
    let value = value.to_ascii_lowercase();
    if matches!(value.as_str(), "none" | "initial" | "unset") {
        return Some(Vec::new());
    }
    let mut columns = Vec::new();
    for token in split_top_level_ws(&value) {
        if let Some(raw) = token
            .strip_prefix("repeat(")
            .and_then(|s| s.strip_suffix(')'))
        {
            let args = split_top_level(raw, b',');
            let [count, group] = args.as_slice() else {
                return None;
            };
            let count = count.trim().parse::<usize>().ok()?;
            let group = split_top_level_ws(group)
                .into_iter()
                .map(|v| track(v, ctx))
                .collect::<Option<Vec<_>>>()?;
            if count == 0
                || group.is_empty()
                || count.saturating_mul(group.len()) > 1000 - columns.len()
            {
                return None;
            }
            for _ in 0..count {
                columns.extend_from_slice(&group)
            }
        } else {
            columns.push(track(token, ctx)?);
            if columns.len() > 1000 {
                return None;
            }
        }
    }
    (!columns.is_empty()).then_some(columns)
}
