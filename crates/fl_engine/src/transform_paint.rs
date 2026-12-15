//! 轴对齐变换后的绘制尺寸。边框和圆角使用变换前的局部 CSS 尺寸求值，
//! 再将厚度和半径各自映射到视口方向。L1 边框盒始终由布局端单独计算。
use crate::{
    fragments::Rect,
    frame::Radii,
    style::{ComputedStyle, LengthPercentage, TransformOp},
};

#[derive(Clone, Copy)]
pub(super) struct BoxScale {
    x: f64,
    y: f64,
    pub active: bool,
}

impl BoxScale {
    pub fn descend(parent: Option<Self>, ops: &[TransformOp]) -> Self {
        let mut scale = parent.unwrap_or(Self {
            x: 1.,
            y: 1.,
            active: false,
        });
        for op in ops {
            match op {
                // 纯整数平移不改变原有 CSS 像素网格，原来需要 CSS 像素对齐的轴仍保持对齐。
                TransformOp::Translate(LengthPercentage::Px(x), LengthPercentage::Px(y))
                    if x.fract() == 0. && y.fract() == 0. => {}
                TransformOp::Translate(..) => scale.active = true,
                TransformOp::Scale(x, y) => {
                    scale.active = true;
                    scale.x *= x;
                    scale.y *= y;
                }
            }
        }
        scale
    }

    /// 两轴的累计比例（可为负）。clip-path 等局部几何据此映射到视口。
    pub fn factors(self) -> [f64; 2] {
        [self.x, self.y]
    }

    /// 两轴累计缩放的符号；负值表示该轴镜像。
    pub fn signs(self) -> [f64; 2] {
        [
            if self.x < 0. { -1. } else { 1. },
            if self.y < 0. { -1. } else { 1. },
        ]
    }

    pub fn invertible(self) -> bool {
        self.x != 0. && self.y != 0. && self.x.is_finite() && self.y.is_finite()
    }

    /// 负比例时源盒的左、右或上、下边互换，颜色也必须随对应的边一起移动。
    pub fn edges<T>(self, mut sides: [T; 4]) -> [T; 4] {
        if self.x < 0. {
            sides.swap(1, 3);
        }
        if self.y < 0. {
            sides.swap(0, 2);
        }
        sides
    }

    pub fn widths(self, [top, right, bottom, left]: [f64; 4]) -> [f64; 4] {
        let (x, y) = (self.x.abs(), self.y.abs());
        self.edges([top * y, right * x, bottom * y, left * x])
    }

    pub fn radii(self, style: &ComputedStyle, rect: Rect) -> Radii {
        let (x, y) = (self.x.abs(), self.y.abs());
        let mut corners = style.resolved_border_radii(rect.width / x, rect.height / y);
        if self.x < 0. {
            corners.swap(0, 1);
            corners.swap(2, 3);
        }
        if self.y < 0. {
            corners.swap(0, 3);
            corners.swap(1, 2);
        }
        corners.map(|[rx, ry]| [rx * x, ry * y])
    }
}
