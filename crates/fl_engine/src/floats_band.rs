//! CSS 2.1 §9.5、§10.3.5：横排块容器里的浮动排除区域。
//! 坐标均相对内容区；每个独立格式化上下文单独维护，不参与普通流外边距折叠。
//!
//! 同一块格式化上下文的浮动对其中所有非独立后代都可见（Blink `ExclusionSpace` 随
//! `ConstraintSpace` 传给子盒，子盒排完再把新增的浮动带回）：[`LayoutContext::bfc_floats`]
//! 按放置顺序记下当前上下文的浮动，排除区域取浮动盒的实时几何，之后的各种平移自动生效。
//! 子盒在临时位置排版，最终位置要等外边距折叠后由父盒平移；每个浮动记下放置时所在
//! 坐标系尚待施加的平移量（`float_shift`），比较时换算到同一坐标系。

use super::{InlineSpace, LayoutContext, NodeId};
use crate::style::FloatSide;

#[derive(Debug, Clone, Copy)]
struct Exclusion {
    side: FloatSide,
    edge: f64,
    top: f64,
    bottom: f64,
}

#[derive(Debug, Default, Clone)]
pub(super) struct Floats(Vec<Exclusion>);

/// 行内格式化上下文逐行的浮动收窄（Blink `LineLayoutOpportunity`）：`floats` 以行内内容的
/// 原点为坐标原点，`width` 为未收窄的可用宽度。断行时按支柱行高估计各行的块轴位置。
#[derive(Debug, Clone)]
pub(super) struct LineBands {
    pub(super) floats: Floats,
    pub(super) width: f64,
    pub(super) line_height: f64,
    /// 试断行求得的各行 `(块轴起点, 行高)`；没有时按支柱行高估计。
    pub(super) line_tops: Vec<(f64, f64)>,
}

impl LineBands {
    /// 第 `index` 行（断行阶段，位置取试断行结果或按支柱行高估计）的 `(左, 右)`。
    pub(super) fn estimate(&self, index: usize) -> (f64, f64) {
        let (top, height) = self.line_tops.get(index).copied().unwrap_or_else(|| {
            let (last_top, last_h) = self.line_tops.last().copied().unwrap_or((0., 0.));
            let k = index - self.line_tops.len().min(index);
            let base = if self.line_tops.is_empty() {
                0.
            } else {
                last_top + last_h
            };
            (base + k as f64 * self.line_height, self.line_height)
        });
        self.floats.line_band(top, height, self.width)
    }
}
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

impl Floats {
    /// 与行盒 `[top, top + height)` 相交的浮动收窄后的 `(左, 右)`（Blink 行布局机会）。
    pub(super) fn line_band(&self, top: f64, height: f64, width: f64) -> (f64, f64) {
        let (mut left, mut right) = (0_f64, width);
        for area in self.0.iter().filter(|a| {
            if height > 0. {
                a.top < top + height && top < a.bottom
            } else {
                a.top <= top && top < a.bottom
            }
        }) {
            if area.side == FloatSide::Left {
                left = left.max(area.edge)
            } else {
                right = right.min(area.edge)
            }
        }
        (left, right)
    }

    /// 是否有浮动延伸到 `top` 以下（之后的行仍可能被收窄）。
    pub(super) fn reaches_below(&self, top: f64) -> bool {
        self.0.iter().any(|a| a.bottom > top)
    }
}

impl LayoutContext<'_> {
    /// 当前块格式化上下文里全部浮动在以 `origin` 为内容区原点、尚待平移 `self.float_shift`
    /// 的坐标系中的排除区域。
    pub(super) fn bfc_exclusions(&self, origin: (f64, f64)) -> Floats {
        Floats(
            self.bfc_floats
                .iter()
                .filter_map(|&(id, shift)| {
                    let r = self.box_rects.get(&id)?;
                    let s = self.style(id);
                    let [mt, mr, mb, ml] = s.margin;
                    let dy = shift - self.float_shift - origin.1;
                    Some(Exclusion {
                        side: s.float,
                        edge: if s.float == FloatSide::Left {
                            r.x + r.width + mr
                        } else {
                            r.x - ml
                        } - origin.0,
                        top: r.y - mt + dy,
                        bottom: r.y + r.height + mb + dy,
                    })
                })
                .collect(),
        )
    }

    /// 放置后的浮动加入当前块格式化上下文。
    fn register_float(&mut self, id: NodeId) {
        let shift = self.float_shift;
        self.bfc_floats.retain(|&(f, _)| f != id);
        self.bfc_floats.push((id, shift));
    }

    pub(super) fn place_band_float(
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
            None => match self.aspect_auto_width(id, &s, InlineSpace::fit_content(width)) {
                Some(w) => w,
                None => {
                    let (min, max) = self.intrinsic_widths(id);
                    (width - ml - mr - hp).max(min).min(max)
                }
            },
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
        self.register_float(id);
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
