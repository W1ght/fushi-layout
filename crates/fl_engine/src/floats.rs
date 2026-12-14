//! CSS 2.1 §9.5、§10.3.5：横排块容器里的浮动排除区域。
//! 坐标均相对内容区；每个独立格式化上下文单独维护，不参与普通流外边距折叠。

use super::{LayoutContext, NodeId};
use crate::style::FloatSide;

struct Exclusion {
    side: FloatSide,
    edge: f64,
    top: f64,
    bottom: f64,
}

#[derive(Default)]
pub(super) struct Floats(Vec<Exclusion>);
impl Floats {
    pub(super) fn clearance(&self, side: FloatSide) -> Option<f64> {
        self.0
            .iter()
            .filter(|a| side == FloatSide::Both || a.side == side)
            .map(|a| a.bottom)
            .reduce(f64::max)
    }

    /// 在当前位置尽量靠行首或行尾。宽度不足时移动到最近的、能释放空间的浮动底边。
    pub(super) fn band(&self, mut top: f64, width: f64, required: f64) -> (f64, f64, f64) {
        loop {
            let (mut left, mut right, mut next) = (0_f64, width, f64::INFINITY);
            for area in self.0.iter().filter(|a| a.top <= top && top < a.bottom) {
                next = next.min(area.bottom);
                if area.side == FloatSide::Left {
                    left = left.max(area.edge)
                } else {
                    right = right.min(area.edge)
                }
            }
            if right - left >= required || !next.is_finite() {
                return (top, left, right);
            }
            top = next;
        }
    }
}

impl LayoutContext<'_> {
    pub(super) fn place_float(
        &mut self,
        id: NodeId,
        floats: &mut Floats,
        origin: (f64, f64),
        width: f64,
        mut top: f64,
    ) {
        let s = self.style(id).clone();
        let [mt, mr, mb, ml] = s.margin;
        let hp = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
        let natural = match self.resolve_length_raw(s.width, Some(width)) {
            Some(v) => Self::to_content_size(v, hp, s.box_sizing),
            // 正交竖排浮动（Blink `ComputeMinMaxSizes` 对正交子盒先排版取块尺寸）：
            // 收缩适应宽度就是它按自身书写模式排版后的块尺寸。
            None if self.is_orthogonal_vertical_auto_width(id) => {
                (self.measure_orthogonal_block(id).width - hp).max(0.0)
            }
            None => {
                let (min, max) = self.intrinsic_widths(id);
                (width - ml - mr - hp).max(min).min(max)
            }
        };
        let content = self.clamp_content_width(natural, &s, width, hp);
        let outer = ml + content + hp + mr;
        if let Some(prev) = floats.0.last() {
            top = top.max(prev.top)
        }
        if let Some(clear) = floats.clearance(s.clear) {
            top = top.max(clear)
        }
        let (top, left, right) = floats.band(top, width, outer);
        let x = if s.float == FloatSide::Left {
            left
        } else {
            right - outer
        };
        let saved = self.width_override.insert(id, content);
        let res = self.layout_block(id, origin.0 + x, origin.1 + top + mt, content, true);
        if let Some(w) = saved {
            self.width_override.insert(id, w);
        } else {
            self.width_override.remove(&id);
        }
        // 按实际边框盒登记高度，空宽浮动不占据行内空间，仍可由 clear 清除。
        floats.0.push(Exclusion {
            side: s.float,
            edge: if s.float == FloatSide::Left {
                x + outer
            } else {
                x
            },
            top,
            bottom: top + mt + res.border_height + mb,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opposing_floats_release_space_at_the_nearest_bottom() {
        let floats = Floats(vec![
            Exclusion {
                side: FloatSide::Left,
                edge: 30.,
                top: 0.,
                bottom: 20.,
            },
            Exclusion {
                side: FloatSide::Right,
                edge: 90.,
                top: 0.,
                bottom: 40.,
            },
        ]);
        assert_eq!(floats.band(0., 100., 45.), (0., 30., 90.));
        assert_eq!(floats.band(0., 100., 65.), (20., 0., 90.));
        assert_eq!(floats.band(0., 100., 115.), (40., 0., 100.));
        assert_eq!(floats.clearance(FloatSide::Left), Some(20.));
        assert_eq!(floats.clearance(FloatSide::Both), Some(40.));
    }
}
