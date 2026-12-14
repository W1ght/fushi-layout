//! CSS Text Decoration 3 §4 `text-shadow`：`none | [ <color>? && <length>{2,3} ]#`。
//! 继承属性；长度在计算值阶段换算为绝对 px，`currentcolor` 留到使用值阶段按 `color` 解析。
use super::{eval_length_px, split_top_level, split_top_level_ws, CascadedColor, ComputedStyle};
use crate::{css_math::LengthContext, frame::DropShadow};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TextShadow {
    offset: [f64; 2],
    blur: f64,
    color: CascadedColor,
}

fn parse_one(input: &str, ctx: LengthContext) -> Option<TextShadow> {
    let mut color = None;
    let mut lengths = [0.; 3];
    let mut count = 0;
    let mut closed = false;
    for token in split_top_level_ws(input) {
        if let Some(c) = CascadedColor::parse(token) {
            if color.replace(c).is_some() {
                return None;
            }
            // 颜色可以在长度序列之前或之后，但不能把长度序列拆开。
            closed = count > 0;
            continue;
        }
        if closed || count >= 3 {
            return None;
        }
        let px = eval_length_px(token, ctx)?;
        // 模糊半径的负字面量使声明无效；数学函数得到的负值截到 0。
        if !px.is_finite() || (count == 2 && px < 0. && !token.contains('(')) {
            return None;
        }
        lengths[count] = if count == 2 { px.max(0.) } else { px };
        count += 1;
    }
    (count >= 2).then_some(TextShadow {
        offset: [lengths[0], lengths[1]],
        blur: lengths[2],
        color: color.unwrap_or(CascadedColor::Current),
    })
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if key != "text-shadow" {
        return false;
    }
    match val.to_ascii_lowercase().as_str() {
        "none" | "initial" => style.text_shadows.clear(),
        // 继承属性的 unset 等同 inherit。
        "inherit" | "unset" => style.text_shadows.clone_from(&parent.text_shadows),
        _ => {
            let entries = split_top_level(val, b',');
            if entries.len() <= 64 {
                if let Some(list) = entries
                    .into_iter()
                    .map(|v| parse_one(v, ctx))
                    .collect::<Option<Vec<_>>>()
                {
                    style.text_shadows = list;
                }
            }
        }
    }
    true
}

impl ComputedStyle {
    /// 绘制帧使用的投影列表，按声明顺序（第一个在最上）。`currentcolor` 取 `color`
    /// 而非 `-webkit-text-fill-color`；全透明的投影不产生像素，直接略去。
    pub(crate) fn used_text_shadows(&self) -> Vec<DropShadow> {
        self.text_shadows
            .iter()
            .map(|s| DropShadow {
                offset: s.offset,
                blur: s.blur,
                color: s.color.resolve(self.color),
            })
            .filter(|s| s.color[3] != 0)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 390.,
            viewport_h: 844.,
            percent_base: None,
        }
    }

    #[test]
    fn parses_color_on_either_side_and_rejects_split_lengths() {
        let a = parse_one("1px 2px 3px red", ctx()).unwrap();
        let b = parse_one("red 1px 2px 3px", ctx()).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.blur, 3.);
        assert!(parse_one("1px red 2px", ctx()).is_none());
        assert!(parse_one("1px 2px -3px", ctx()).is_none());
        assert!(parse_one("1px", ctx()).is_none());
        assert!(parse_one("1px 2px 3px 4px", ctx()).is_none());
        let em = parse_one("0.5em 0 currentcolor", ctx()).unwrap();
        assert_eq!(em.offset, [8., 0.]);
        assert_eq!(em.color, CascadedColor::Current);
    }
}
