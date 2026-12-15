//! 绘制属性。百分比圆角在边框盒尺寸已知后才求值，二维溢出的联动在层叠完成后处理。
use super::{
    block_end_idx, block_start_idx, inline_end_idx, inline_start_idx, parse_length_percentage,
    parse_scale_factor, split_top_level, split_top_level_ws, ComputedStyle, Direction,
    LengthContext, LengthPercentage, WritingMode,
};

/// CSS Overflow 3 的单轴计算值。纯 clip 裁剪内容，但不建立滚动容器。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Clip,
    Hidden,
    Scroll,
    Auto,
}

impl Overflow {
    pub fn clips(self) -> bool {
        self != Self::Visible
    }

    /// `ComputedStyle::IsOverflowValueScrollable*`：hidden / scroll / auto 可滚动（hidden 也能被
    /// 脚本滚动），visible / clip 不能。全仓判定滚动容器都经这里。
    pub(crate) fn scrollable(self) -> bool {
        matches!(self, Self::Hidden | Self::Scroll | Self::Auto)
    }

    fn computed_with_scroll(self) -> Self {
        match self {
            Self::Visible => Self::Auto,
            Self::Clip => Self::Hidden,
            _ => self,
        }
    }

    fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "visible" => Self::Visible,
            "clip" => Self::Clip,
            "hidden" => Self::Hidden,
            "auto" | "overlay" => Self::Auto,
            "scroll" => Self::Scroll,
            _ => return None,
        })
    }
}

type Radius = [LengthPercentage; 2];
pub(super) const SQUARE: [Radius; 4] = [const { [LengthPercentage::ZERO; 2] }; 4];

/// 两轴 overflow 的计算值，以及是否有一轴建立滚动容器（第三项）。
///
/// - 表格：CSS 2.2 §11.1.1（<https://www.w3.org/TR/CSS22/visufx.html#overflow>）与
///   css-overflow-3 §3（<https://drafts.csswg.org/css-overflow-3/#overflow-control>）规定 overflow
///   只适用于块容器（及 flex / grid 容器），表格盒不在其列。实测 Chrome for Testing 158 对表格
///   只认「两轴都 hidden」这一种裁剪；两轴都是 visible / clip 时保持指定值，其余组合两轴都按
///   visible（25 种指定值组合的 `getComputedStyle` 逐一核对）。
/// - 随后（表格同样适用）按 css-overflow-3 §3 的计算值规则：一轴为 hidden / scroll / auto 时，
///   另一轴的 visible 计算为 auto、clip 计算为 hidden。
fn computed_overflow(is_table: bool, x: Overflow, y: Overflow) -> (Overflow, Overflow, bool) {
    let visible_or_clip = |o: Overflow| matches!(o, Overflow::Visible | Overflow::Clip);
    let (x, y) = if !is_table || (visible_or_clip(x) && visible_or_clip(y)) {
        (x, y)
    } else if x == Overflow::Hidden && y == Overflow::Hidden {
        (Overflow::Hidden, Overflow::Hidden)
    } else {
        (Overflow::Visible, Overflow::Visible)
    };
    if x.scrollable() || y.scrollable() {
        (x.computed_with_scroll(), y.computed_with_scroll(), true)
    } else {
        (x, y, false)
    }
}

impl ComputedStyle {
    pub(super) fn compute_overflow(&mut self) {
        let is_table = self.table.role == super::TableRole::Table;
        let (x, y, scroll_or_clip) = computed_overflow(is_table, self.overflow_x, self.overflow_y);
        self.overflow_x = x;
        self.overflow_y = y;
        // 布局侧的这个旧字段只用于 flex 自动最小尺寸，纯 clip 仍需保留内容下限。
        self.overflow_scroll_or_clip = scroll_or_clip;
    }

    /// 返回边框外沿的四角半径，按左上、右上、右下、左下排列，单位 CSS px。
    pub fn resolved_border_radii(&self, width: f64, height: f64) -> [[f64; 2]; 4] {
        if width <= 0. || height <= 0. {
            return [[0.; 2]; 4];
        }
        let mut radii = self.border_radius.each_ref().map(|[x, y]| {
            [
                x.resolve(Some(width)).max(0.),
                y.resolve(Some(height)).max(0.),
            ]
        });
        // CSS Backgrounds §4.5：取四边约束的最小缩放因子，一起缩小全部横纵半径。
        let mut scale: f64 = 1.;
        for (i, length) in [width, height, width, height].into_iter().enumerate() {
            let axis = i % 2;
            let sum = radii[i][axis] + radii[(i + 1) % 4][axis];
            if sum > length {
                scale = scale.min(length / sum);
            }
        }
        for r in &mut radii {
            if r.contains(&0.) {
                *r = [0.; 2];
            } else {
                r[0] *= scale;
                r[1] *= scale;
            }
        }
        radii
    }

    /// 用边框盒宽高求内边距边缘曲线（内容溢出时的裁剪边界）。
    pub fn resolved_padding_radii(&self, width: f64, height: f64) -> [[f64; 2]; 4] {
        inset_radii(self.resolved_border_radii(width, height), self.border_width)
    }
}

/// 按边框的实际厚度内缩外沿曲线。任一方向没有剩余半径时，该角为直角。
pub fn inset_radii(mut radii: [[f64; 2]; 4], [t, r, b, l]: [f64; 4]) -> [[f64; 2]; 4] {
    for (corner, [dx, dy]) in radii.iter_mut().zip([[l, t], [r, t], [r, b], [l, b]]) {
        *corner = if corner[0] > dx && corner[1] > dy {
            [corner[0] - dx, corner[1] - dy]
        } else {
            [0., 0.]
        };
    }
    radii
}

fn radius_dimension(token: &str, ctx: LengthContext) -> Option<LengthPercentage> {
    let value = parse_length_percentage(token, ctx)?;
    // 负的字面量使整条声明无效；函数中得到的负半径则按属性的允许范围截断。
    match value {
        LengthPercentage::Px(n) | LengthPercentage::Percent(n)
            if n < 0. && !token.contains('(') =>
        {
            None
        }
        _ => Some(value),
    }
}

fn corners(input: &str, ctx: LengthContext) -> Option<[LengthPercentage; 4]> {
    let tokens = split_top_level_ws(input);
    let order = match tokens.len() {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        4 => [0, 1, 2, 3],
        _ => return None,
    };
    let values = tokens
        .into_iter()
        .map(|token| radius_dimension(token, ctx))
        .collect::<Option<Vec<_>>>()?;
    Some(order.map(|i| values[i].clone()))
}

pub(super) fn parse_radii(input: &str, ctx: LengthContext) -> Option<[Radius; 4]> {
    let axes = split_top_level(input, b'/');
    let x = corners(axes.first()?, ctx)?;
    let y = match axes.as_slice() {
        [_] => x.clone(),
        [_, v] => corners(v, ctx)?,
        _ => return None,
    };
    Some(std::array::from_fn(|i| [x[i].clone(), y[i].clone()]))
}

fn corner_index(key: &str, style: &ComputedStyle) -> Option<usize> {
    let (block, inline) = match key {
        "border-top-left-radius" => return Some(0),
        "border-top-right-radius" => return Some(1),
        "border-bottom-right-radius" => return Some(2),
        "border-bottom-left-radius" => return Some(3),
        "border-start-start-radius" => (true, true),
        "border-start-end-radius" => (true, false),
        "border-end-end-radius" => (false, false),
        "border-end-start-radius" => (false, true),
        _ => return None,
    };
    let wm = style.writing_mode;
    let block = if block {
        block_start_idx(wm)
    } else {
        block_end_idx(wm)
    };
    let inline = match wm {
        WritingMode::HorizontalTb if inline => inline_start_idx(wm, style.direction),
        WritingMode::HorizontalTb => inline_end_idx(wm, style.direction),
        _ if inline == (style.direction == Direction::Ltr) => 0,
        _ => 2,
    };
    // 边序为上右下左，相邻两边中顺时针较后者即角序。
    Some(if (block + 1) % 4 == inline {
        inline
    } else {
        block
    })
}

fn parse_corner(val: &str, ctx: LengthContext) -> Option<Radius> {
    let tokens = split_top_level_ws(val);
    let x = radius_dimension(tokens.first()?, ctx)?;
    let y = match tokens.as_slice() {
        [_] => x.clone(),
        [_, v] => radius_dimension(v, ctx)?,
        _ => return None,
    };
    Some([x, y])
}

fn parse_overflow(val: &str, parent: &ComputedStyle, shorthand: bool) -> Option<[Overflow; 2]> {
    match val {
        "initial" | "unset" => return Some([Overflow::Visible; 2]),
        "inherit" => return Some([parent.overflow_x, parent.overflow_y]),
        _ => {}
    }
    let tokens = split_top_level_ws(val);
    match tokens.as_slice() {
        [v] => Some([Overflow::parse(v)?; 2]),
        [x, y] if shorthand => Some([Overflow::parse(x)?, Overflow::parse(y)?]),
        _ => None,
    }
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    match key {
        "overflow" | "overflow-x" | "overflow-y" | "overflow-block" | "overflow-inline" => {
            let horizontal = style.writing_mode == WritingMode::HorizontalTb;
            let axis = match key {
                "overflow-block" if horizontal => "overflow-y",
                "overflow-block" => "overflow-x",
                "overflow-inline" if horizontal => "overflow-x",
                "overflow-inline" => "overflow-y",
                _ => key,
            };
            if let Some([x, y]) =
                parse_overflow(&val.to_ascii_lowercase(), parent, key == "overflow")
            {
                if axis != "overflow-y" {
                    style.overflow_x = x;
                }
                if axis != "overflow-x" {
                    style.overflow_y = y;
                }
            }
        }
        "opacity" => match val.to_ascii_lowercase().as_str() {
            "initial" | "unset" => style.opacity = 1.,
            "inherit" => style.opacity = parent.opacity,
            _ => {
                if let Some(alpha) = parse_scale_factor(val) {
                    style.opacity = alpha.clamp(0., 1.)
                }
            }
        },
        "border-radius" => match val.to_ascii_lowercase().as_str() {
            "initial" | "unset" => style.border_radius = SQUARE,
            "inherit" => style.border_radius = parent.border_radius.clone(),
            _ => {
                if let Some(radii) = parse_radii(val, ctx) {
                    style.border_radius = radii
                }
            }
        },
        _ if key.ends_with("-radius") => {
            let Some(i) = corner_index(key, style) else {
                return false;
            };
            match val.to_ascii_lowercase().as_str() {
                "initial" | "unset" => style.border_radius[i] = SQUARE[i].clone(),
                "inherit" => style.border_radius[i] = parent.border_radius[i].clone(),
                _ => {
                    if let Some(radius) = parse_corner(val, ctx) {
                        style.border_radius[i] = radius
                    }
                }
            }
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Overflow; 5] = [
        Overflow::Visible,
        Overflow::Clip,
        Overflow::Hidden,
        Overflow::Scroll,
        Overflow::Auto,
    ];

    /// 改写前的逐步赋值实现，只作对照：先把表格的非 hidden 轴压成 visible，再让两轴互相拉齐，
    /// 最后按可滚动轴换算。
    fn stepwise(is_table: bool, mut x: Overflow, mut y: Overflow) -> (Overflow, Overflow, bool) {
        let clip_or_visible = |o: Overflow| matches!(o, Overflow::Clip | Overflow::Visible);
        if is_table && !(clip_or_visible(x) && clip_or_visible(y)) {
            if x != Overflow::Hidden {
                x = Overflow::Visible;
            }
            if y != Overflow::Hidden {
                y = Overflow::Visible;
            }
            if x == Overflow::Visible {
                y = Overflow::Visible;
            } else if y == Overflow::Visible {
                x = Overflow::Visible;
            }
        }
        let scroll = x.scrollable() || y.scrollable();
        if scroll {
            x = x.computed_with_scroll();
            y = y.computed_with_scroll();
        }
        (x, y, scroll)
    }

    /// 穷举两轴 5 × 5 种指定值与是否表格，新写法与逐步赋值的结果逐一相同。
    #[test]
    fn computed_overflow_matches_stepwise_for_all_inputs() {
        for is_table in [false, true] {
            for x in ALL {
                for y in ALL {
                    assert_eq!(
                        computed_overflow(is_table, x, y),
                        stepwise(is_table, x, y),
                        "table={is_table} x={x:?} y={y:?}"
                    );
                }
            }
        }
    }

    /// 表格只保留两轴都 hidden 的裁剪（Chrome for Testing 158 实测）。
    #[test]
    fn table_keeps_only_double_hidden() {
        use Overflow::*;
        assert_eq!(
            computed_overflow(true, Hidden, Hidden),
            (Hidden, Hidden, true)
        );
        assert_eq!(
            computed_overflow(true, Hidden, Auto),
            (Visible, Visible, false)
        );
        assert_eq!(
            computed_overflow(true, Clip, Visible),
            (Clip, Visible, false)
        );
        assert_eq!(
            computed_overflow(false, Clip, Scroll),
            (Hidden, Scroll, true)
        );
    }
}
