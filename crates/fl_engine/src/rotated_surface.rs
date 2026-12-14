//! 无子内容的纯色盒可以作为独立矢量表面绘制。布局边界用原始 CSS 坐标；
//! 绘制只在局部坐标对齐边缘，不将斜边包围盒误当成新的水平边框。
use crate::{
    dom::{DomTree, NodeId, NodeKind},
    fragments::Rect,
    frame::{self, Command, Scene},
    style::{ComputedStyle, TransformOp},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::fmt::Write;

pub(crate) fn angle(value: &str) -> Option<f64> {
    let s = value.trim().to_ascii_lowercase();
    for (unit, factor) in [
        ("deg", std::f64::consts::PI / 180.),
        ("grad", std::f64::consts::PI / 200.),
        ("rad", 1.),
        ("turn", std::f64::consts::TAU),
    ] {
        if let Some(raw) = s.strip_suffix(unit) {
            let v = raw.parse::<f64>().ok()? * factor;
            return v.is_finite().then_some(v);
        }
    }
    s.parse::<f64>().ok().filter(|v| *v == 0.)
}

#[derive(Clone, Debug)]
pub(crate) struct Sequence(Vec<Step>);
#[derive(Clone, Debug)]
enum Step {
    Rotate(f64),
    Axis(TransformOp),
}

#[derive(Clone, Copy)]
struct Affine {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    x: f64,
    y: f64,
}

pub(crate) struct Surface {
    m: Affine,
    w: f64,
    h: f64,
    color: [u8; 4],
}

impl Sequence {
    /// 旋转索引是它之前的非旋转操作数，保留连续旋转与两侧变换的顺序。
    pub(crate) fn new(ops: Vec<TransformOp>, rotations: Vec<(usize, f64)>) -> Self {
        let mut ordered = Vec::with_capacity(ops.len() + rotations.len());
        let mut rotation = rotations.into_iter().peekable();
        for (i, op) in ops.into_iter().enumerate() {
            while rotation.peek().is_some_and(|(at, _)| *at == i) {
                ordered.push(Step::Rotate(rotation.next().unwrap().1));
            }
            ordered.push(Step::Axis(op));
        }
        ordered.extend(rotation.map(|(_, v)| Step::Rotate(v)));
        Self(ordered)
    }
    fn matrix(&self, style: &ComputedStyle, r: Rect) -> Affine {
        let ox = style.transform_origin[0].resolve(Some(r.width));
        let oy = style.transform_origin[1].resolve(Some(r.height));
        let mut m = Affine {
            a: 1.,
            b: 0.,
            c: 0.,
            d: 1.,
            x: r.x + ox,
            y: r.y + oy,
        };
        for op in &self.0 {
            match op {
                Step::Rotate(v) => {
                    let (s, c) = libm::sincos(*v);
                    (m.a, m.b, m.c, m.d) = (
                        m.a * c + m.c * s,
                        m.b * c + m.d * s,
                        m.c * c - m.a * s,
                        m.d * c - m.b * s,
                    );
                }
                Step::Axis(TransformOp::Scale(x, y)) => {
                    m.a *= x;
                    m.b *= x;
                    m.c *= y;
                    m.d *= y;
                }
                Step::Axis(TransformOp::Translate(x, y)) => {
                    let dx = x.resolve(Some(r.width));
                    let dy = y.resolve(Some(r.height));
                    m.x += m.a * dx + m.c * dy;
                    m.y += m.b * dx + m.d * dy;
                }
            }
        }
        m.x -= m.a * ox + m.c * oy;
        m.y -= m.b * ox + m.d * oy;
        m
    }

    pub(crate) fn resolve(
        &self,
        dom: &DomTree,
        id: NodeId,
        style: &ComputedStyle,
        r: Rect,
    ) -> Option<(Rect, Surface)> {
        if matches!(
            dom.tag_name(id),
            Some(
                "html"
                    | "body"
                    | "img"
                    | "svg"
                    | "canvas"
                    | "iframe"
                    | "input"
                    | "button"
                    | "video"
                    | "br"
                    | "hr"
                    | "details"
                    | "summary"
            )
        ) || style.gradient.is_some()
            || !style.shadows.is_empty()
            || style.button.is_some()
            || style.display == crate::style::Display::ListItem
            || style.resolved_border_radii(r.width, r.height) != [[0.; 2]; 4]
            || dom
                .node(id)
                .children
                .iter()
                .any(|&c| !matches!(dom.node(c).kind, NodeKind::Comment))
        {
            return None;
        }
        let mut color = None;
        for (width, paint) in style.border_width.into_iter().zip(style.border_colors()) {
            if width > 0. {
                if color.is_some_and(|c| c != paint) {
                    return None;
                }
                color = Some(paint);
            }
        }
        let bounds = self.matrix(style, r).bounds(r.width, r.height)?;
        let local = frame::snapped(r, 1.);
        Some((
            bounds,
            Surface {
                m: self.matrix(style, local),
                w: local.width,
                h: local.height,
                color: color.unwrap_or_default(),
            },
        ))
    }
}

impl Affine {
    fn bounds(self, w: f64, h: f64) -> Option<Rect> {
        let x0 = self.x + (self.a * w).min(0.) + (self.c * h).min(0.);
        let y0 = self.y + (self.b * w).min(0.) + (self.d * h).min(0.);
        let width = self.a.abs() * w + self.c.abs() * h;
        let height = self.b.abs() * w + self.d.abs() * h;
        [x0, y0, width, height]
            .iter()
            .all(|v| v.is_finite())
            .then_some(Rect {
                x: x0,
                y: y0,
                width,
                height,
            })
    }
}

impl Surface {
    /// 命中区域：局部矩形 `(0, 0, w, h)` 与它到页面坐标的仿射（射影矩阵形式）。
    pub(crate) fn hit_shape(&self) -> (Rect, crate::transform3d::Projective) {
        let m = self.m;
        (
            Rect {
                x: 0.,
                y: 0.,
                width: self.w,
                height: self.h,
            },
            [m.a, m.c, m.x, m.b, m.d, m.y, 0., 0., 1.],
        )
    }

    pub(crate) fn transform(&mut self, sx: f64, sy: f64, tx: f64, ty: f64) {
        let m = &mut self.m;
        m.a *= sx;
        m.c *= sx;
        m.x = m.x * sx + tx;
        m.b *= sy;
        m.d *= sy;
        m.y = m.y * sy + ty;
    }

    pub(crate) fn paint(&self, scene: &mut Scene, style: &ComputedStyle) {
        let Self { m, w, h, color } = *self;
        if m.a * m.d == m.b * m.c
            || w <= 0.
            || h <= 0.
            || style.opacity <= 0.
            || (color[3] == 0 && style.background_color[3] == 0)
        {
            return;
        }
        let Some(r) = m.bounds(w, h) else {
            return;
        };
        let x = r.x.floor() - 1.;
        let y = r.y.floor() - 1.;
        let width = (r.x + r.width).ceil() - x + 1.;
        let height = (r.y + r.height).ceil() - y + 1.;
        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><g transform="matrix({} {} {} {} {} {})">"#,
            m.a,
            m.b,
            m.c,
            m.d,
            m.x - x,
            m.y - y
        );
        let outer = format!("M0 0H{w}V{h}H0Z");
        let mut add = |path: &str, [red, green, blue, alpha]: [u8; 4]| {
            if alpha != 0 {
                write!(svg,r#"<path fill="rgb({red},{green},{blue})" fill-opacity="{}" fill-rule="evenodd" d="{path}"/>"#,f64::from(alpha)/255.).unwrap();
            }
        };
        add(&outer, style.background_color);
        let [t, right, b, l] = style.border_width;
        let inner_right = w - right;
        let inner_bottom = h - b;
        if color[3] == 255 && style.border_width.contains(&0.) {
            // 部分边框不能由相接的两条闭合路径相减，抗锯齿边缘会出现接缝。
            // 不透明同色边框先画水平边，再画垂直边，整体透明度由外层统一合成。
            let [red, green, blue, _] = color;
            for (x, y, width, height) in [
                (0., 0., w, t),
                (0., inner_bottom, w, b),
                (0., 0., l, h),
                (inner_right, 0., right, h),
            ] {
                if width > 0. && height > 0. {
                    write!(svg, r#"<rect x="{x}" y="{y}" width="{width}" height="{height}" fill="rgb({red},{green},{blue})"/>"#).unwrap();
                }
            }
        } else if inner_right > l && inner_bottom > t {
            add(
                &format!("{outer}M{l} {t}H{inner_right}V{inner_bottom}H{l}Z"),
                color,
            );
        } else {
            add(&outer, color);
        }
        svg.push_str("</g></svg>");
        if style.opacity < 1. {
            scene.commands.push(Command::Push {
                opacity: style.opacity,
                clip: None,
            });
        }
        scene.image(
            &format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg)),
            Rect {
                x,
                y,
                width,
                height,
            },
        );
        if style.opacity < 1. {
            scene.commands.push(Command::Pop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{render_html, style::MatrixInjection, RenderOptions};
    use std::path::Path;

    fn bounds(css: &str, content: &str) -> Rect {
        let html = format!("<!doctype html><style>body{{margin:0}}div{{width:40px;height:20px;transform-origin:0 0;{css}}}</style><div>{content}</div>");
        let opts = RenderOptions {
            case_id: "unit/rotated.html".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
        };
        let out = render_html(&html, Path::new("."), &opts).unwrap();
        out.layout_dump.root.children[1].children[0].rect.into()
    }

    #[test]
    fn validates_angles_and_preserves_order() {
        for token in ["90deg", "  100grad ", ".25turn", "1.5707963267948966rad"] {
            assert!((angle(token).unwrap() - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
        }
        for invalid in ["", "45", "45px", "12 deg", "NaNdeg", "infrad"] {
            assert_eq!(angle(invalid), None);
        }
        let shift_first = bounds("transform:rotate(90deg) translateX(50%)", "");
        let rotate_first = bounds("transform:translateX(50%) rotateZ(.25turn)", "");
        for (r, x, y) in [(shift_first, -20., 20.), (rotate_first, 0., 0.)] {
            assert!((r.x - x).abs() < 1e-10 && (r.y - y).abs() < 1e-10);
            assert!((r.width - 20.).abs() < 1e-10 && (r.height - 40.).abs() < 1e-10);
        }
    }

    #[test]
    fn boxes_with_content_rotate_through_the_general_matrix() {
        use crate::transform3d::Matrix4;
        let initial = "transform:translate(3px, 5px)";
        let local = Rect {
            x: 0.,
            y: 0.,
            width: 40.,
            height: 20.,
        };
        for (tail, matrix) in [
            (
                "rotate(10deg) translateX(31px)",
                Matrix4::rotation([0., 0., 1.], 10.).mul(&Matrix4::translation(31., 0., 0.)),
            ),
            (
                "scale(3) rotate(44deg)",
                Matrix4::scaling(3., 3., 1.).mul(&Matrix4::rotation([0., 0., 1.], 44.)),
            ),
        ] {
            let css = format!("{initial};transform:{tail}");
            let rect = bounds(&css, "<span></span>");
            let want = matrix.map_rect_bounds(local).unwrap();
            // L1 转储按 LayoutUnit 记录，允许 1/64 px 的量化。
            for (got, want) in [
                (rect.x, want.x),
                (rect.y, want.y),
                (rect.width, want.width),
                (rect.height, want.height),
            ] {
                assert!((got - want).abs() <= 1. / 64., "{tail}: {got} vs {want}");
            }
        }
        // 非法的旋转角使整条声明无效，沿用上一条合法声明。
        let rect = bounds(&format!("{initial};transform:rotate(12px) scale(2)"), "<span></span>");
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (3., 5., 40., 20.)
        );
        let rect = bounds("transform:rotate(25deg);transform:none", "");
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (0., 0., 40., 20.)
        );
    }
}
