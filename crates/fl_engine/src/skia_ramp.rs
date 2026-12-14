//! Windows 预编译 Skia 的标量路径会分别舍入乘与加。对不透明、双端色标的
//! 纵向渐变显式使用融合乘加，圆角、裁剪与合成仍由 Skia 负责。
//! 参考 https://github.com/google/skia/blob/main/src/opts/SkRasterPipeline_opts.h
use super::super::Bounds;
use skia_safe::{
    images, AlphaType, Color4f, ColorType, Data, FilterMode, ImageInfo, Matrix, Paint, TileMode,
};

#[path = "gradient_noise.rs"]
mod noise;

type Rgb = [f32; 3];
type Row = [Rgb; 8];

struct Ramp {
    start: Rgb,
    delta: Rgb,
}

impl Ramp {
    fn row(&self, t: f32, y: usize) -> Row {
        let color: Rgb =
            std::array::from_fn(|i| libm::fmaf(self.delta[i], t.clamp(0., 1.), self.start[i]));
        std::array::from_fn(|x| {
            let d = (noise::dither(x as u32, y as u32) / 255.) as f32;
            color.map(|v| (v + d).clamp(0., 1.))
        })
    }
}

pub(super) struct Sampler {
    origin: [f32; 2],
    scale: [f32; 2],
    dpr: f32,
    ramp: Ramp,
    rows: Vec<Row>,
    width: i32,
}

impl Sampler {
    pub(super) fn new(
        rect: Bounds,
        dpr: f64,
        colors: &[Color4f],
        stops: &[f32],
        repeat: bool,
    ) -> Option<Self> {
        let [a, b] = colors else {
            return None;
        };
        if stops != [0., 1.] || a.a != 1. || b.a != 1. {
            return None;
        }
        let ramp = Ramp {
            start: [a.r, a.g, a.b],
            delta: [b.r - a.r, b.g - a.g, b.b - a.b],
        };
        let dpr = dpr as f32;
        let [w, h] = [rect.width as f32, rect.height as f32];
        let [pw, ph] = [w * dpr, h * dpr];
        if !(pw > 0. && ph > 0. && pw <= 16384. && ph <= 16384.) {
            return None;
        }
        let mut s = Self {
            origin: [rect.x as f32 * dpr, rect.y as f32 * dpr],
            scale: [1., ph.recip()],
            dpr,
            ramp,
            rows: vec![],
            width: 0,
        };
        if repeat {
            // 与 SkPictureShader 一致，限制面积后向上取整。纵向渐变横轴只有
            // 八种抖动相位，缓存每行一个周期，不分配整张中间纹理。
            let shrink = (2048. / (pw * ph).sqrt()).min(1.);
            let [tw, th] = [(pw * shrink).ceil(), (ph * shrink).ceil()];
            let inv = |n: f32, css: f32| ((n / css).recip() * dpr).recip();
            s.scale = [inv(tw, w), inv(th, h)];
            s.width = tw as i32;
            s.rows = (0..th as usize)
                .map(|y| {
                    s.ramp
                        .row((y as f32 + 0.5) / th, y)
                        .map(|rgb| rgb.map(|v| (v * 255.).round_ties_even() * (1. / 255.)))
                })
                .collect();
        }
        Some(s)
    }

    fn sample(&self, x: f32, y: f32) -> (Rgb, f32) {
        let mut color = [0f32; 3];
        // 预乘纹理四个采样权重分别舍入后，浮点和未必恰为一。
        // 保留插值的 alpha 参与 source-over，以免遗漏背景贡献。
        let mut alpha = 0.;
        let fx = (x + 0.5).rem_euclid(1.);
        let fy = (y + 0.5).rem_euclid(1.);
        for (iy, wy) in [(y - 0.5, 1. - fy), (y + 0.5, fy)] {
            let row = &self.rows[(iy.floor() as i32).rem_euclid(self.rows.len() as i32) as usize];
            for (ix, wx) in [(x - 0.5, 1. - fx), (x + 0.5, fx)] {
                let texel = row[(ix.floor() as i32).rem_euclid(self.width) as usize % 8];
                alpha += wx * wy;
                for i in 0..3 {
                    color[i] = libm::fmaf(wx * wy, texel[i], color[i]);
                }
            }
        }
        (color, alpha)
    }

    pub(super) fn paint(&self, [x, y, w, h]: [i32; 4], expanded: bool) -> Option<Paint> {
        // 无需重采样时，一个抖动周期即可覆盖整行。保留浮点颜色直至圆角
        // 覆盖率与背景合成完成，否则边缘像素会被提前量化。
        let (w, mode) = if self.rows.is_empty() {
            (8, TileMode::Repeat)
        } else {
            (w, TileMode::Clamp)
        };
        let mut pixels = Vec::with_capacity((w * h * 16) as usize);
        let [sx, sy] = self.scale;
        let tx = (x as f32 - self.origin[0]) * sx;
        let ty = (y as f32 - self.origin[1]) * sy;
        for j in 0..h {
            let v = libm::fmaf(j as f32 + 0.5, sy, ty);
            let direct = self.rows.is_empty().then(|| self.ramp.row(v, j as usize));
            for i in 0..w {
                let (rgb, alpha) = match &direct {
                    Some(row) => (row[i as usize % 8], 1.),
                    None => self.sample(libm::fmaf(i as f32 + 0.5, sx, tx), v),
                };
                for v in [rgb[0], rgb[1], rgb[2], alpha] {
                    pixels.extend_from_slice(&v.to_ne_bytes());
                }
            }
        }
        let info = ImageInfo::new((w, h), ColorType::RGBAF32, AlphaType::Premul, None);
        let image = images::raster_from_data(&info, Data::new_copy(&pixels), info.min_row_bytes())?;
        let mut matrix = Matrix::translate((x as f32 / self.dpr, y as f32 / self.dpr));
        matrix.pre_scale((1. / self.dpr, 1. / self.dpr), None);
        let shader =
            image.to_shader((mode, TileMode::Clamp), FilterMode::Nearest, Some(&matrix))?;
        let mut paint = Paint::default();
        paint.set_shader(shader).set_anti_alias(expanded);
        Some(paint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sampler(repeat: bool) -> Sampler {
        Sampler::new(
            Bounds {
                x: 0.,
                y: 0.,
                width: 15.,
                height: 11.,
            },
            1.5,
            &[Color4f::new(1., 0., 0., 1.), Color4f::new(0., 0., 1., 1.)],
            &[0., 1.],
            repeat,
        )
        .unwrap()
    }

    #[test]
    fn repeat_wraps_at_texture_size_before_dither_period() {
        let s = sampler(true);
        assert_eq!(s.width, 23);
        assert_eq!(s.rows.len(), 17);
        assert_eq!(s.sample(-0.5, 0.5).0, s.rows[0][22 % 8]);
        assert_eq!(s.sample(23.5, 17.5).0, s.rows[0][0]);
        let (mid, _) = s.sample(0., 0.);
        assert!((mid[0] - 0.5).abs() < 0.005 && (mid[2] - 0.5).abs() < 0.005);
    }

    #[test]
    fn direct_gradient_keeps_fractional_coverage_before_compositing() {
        let s = sampler(false);
        let row = s.ramp.row(0.25, 3);
        assert!(row.iter().any(|rgb| (rgb[0] * 255.).fract() != 0.));
        assert_eq!(row, s.ramp.row(0.25, 11));
        assert_eq!(s.ramp.row(-0.5, 3), s.ramp.row(0., 3));
        assert_eq!(s.ramp.row(1.5, 3), s.ramp.row(1., 3));
    }
}
