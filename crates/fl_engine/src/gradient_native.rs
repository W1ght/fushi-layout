//! 独立重复的 CSS 渐变先录制一张未缩放的图片，由 Skia 按真实变换选择图块分辨率。
//! 对齐软件图层中图片着色器的采样规则，避免非整数 DPR 多次舍入。
use crate::frame::skia_contour;
use crate::frame::tiles;
use crate::{fragments::Rect as Bounds, frame::Radii};
use skia_safe::{
    gradient, surfaces, AlphaType, Color4f, ColorType, FilterMode, ImageInfo, Paint,
    PictureRecorder, Rect, TileMode,
};
use tiny_skia::Pixmap;

pub(super) struct Layer {
    pub start: [u32; 2],
    pub bounds: Bounds,
    pub radii: Radii,
    pub tiled: bool,
}

pub(super) fn paint(
    target: &mut Pixmap,
    layer: Layer,
    origin: [f64; 2],
    size: [f64; 2],
    dpr: f64,
    direction: [f64; 2],
    ramp: &[(f64, [f64; 4])],
) -> Result<(), String> {
    let [w, h] = size;
    let [dx, dy] = direction;
    let length = dx.abs() * w + dy.abs() * h;
    let start = ramp.first().unwrap().0;
    let end = ramp.last().unwrap().0;
    let mut stops = Vec::with_capacity(ramp.len());
    let mut colors = Vec::with_capacity(ramp.len());
    for &(t, [r, g, b, a]) in ramp {
        stops.push(((t - start) / (end - start)) as f32);
        colors.push(if a > 0. {
            Color4f::new(
                (r / a) as f32,
                (g / a) as f32,
                (b / a) as f32,
                (a / 255.) as f32,
            )
        } else {
            Color4f::new(0., 0., 0., 0.)
        });
    }
    let color_spec = gradient::Colors::new(&colors, Some(&stops), TileMode::Clamp, None);
    let grad = gradient::Gradient::new(
        color_spec,
        gradient::Interpolation {
            in_premul: gradient::interpolation::InPremul::Yes,
            ..Default::default()
        },
    );
    let point = |t: f64| {
        (
            (w * 0.5 + (t - 0.5 * length) * dx) as f32,
            (h * 0.5 + (t - 0.5 * length) * dy) as f32,
        )
    };
    let shader = gradient::shaders::linear_gradient((point(start), point(end)), &grad, None)
        .ok_or("生成渐变色标失败")?;
    let bounds = Rect::from_wh(w as f32, h as f32);
    let mut paint = Paint::default();
    paint.set_shader(shader).set_dither(true);
    let fill = if layer.tiled {
        let mut recorder = PictureRecorder::new();
        recorder
            .begin_recording(bounds, false)
            .draw_rect(bounds, &paint);
        let picture = recorder
            .finish_recording_as_picture(None)
            .ok_or("渐变录制失败")?;
        let shader = picture.to_shader(
            (TileMode::Repeat, TileMode::Repeat),
            FilterMode::Linear,
            None,
            None,
        );
        let mut fill = Paint::default();
        fill.set_shader(shader);
        fill
    } else {
        paint
    };
    let mut fill = fill;
    fill.set_anti_alias(true);
    let [ox, oy] = layer.start.map(|n| n as i32);
    let w = target.width() as i32;
    let h = target.height() as i32;
    let info = ImageInfo::new(
        (tiles::SIDE, tiles::SIDE),
        ColorType::RGBA8888,
        AlphaType::Premul,
        None,
    );
    let stride = info.min_row_bytes();
    let mut storage = vec![0; stride * tiles::SIDE as usize];
    for ([tx, ty], [left, top, right, bottom]) in tiles::regions([ox, oy, ox + w, oy + h]) {
        storage.fill(0);
        {
            let mut surf = surfaces::wrap_pixels(&info, &mut storage, stride, None)
                .ok_or("渐变表面创建失败")?;
            let canvas = surf.canvas();
            canvas.translate((-tx as f32, -ty as f32));
            canvas.scale((dpr as f32, dpr as f32));
            let clip = skia_contour::contour(canvas, layer.bounds, layer.radii, true)
                .ok_or("渐变轮廓无效")?;
            canvas.reset_matrix();
            canvas.clip_path(&clip, None, true);
            canvas.translate((
                (origin[0] - f64::from(tx)) as f32,
                (origin[1] - f64::from(ty)) as f32,
            ));
            canvas.scale((dpr as f32, dpr as f32));
            // 这里的 bounds 是平铺单元，目标范围由上方的外轮廓裁剪。
            // 限制到单元内部会把重复区以及起点前的半像素错误留空。
            canvas.draw_paint(&fill);
        }
        for y in top..bottom {
            let dst = (((y - oy) * w + left - ox) * 4) as usize;
            let from = (y - ty) as usize * stride + ((left - tx) * 4) as usize;
            let len = ((right - left) * 4) as usize;
            target.data_mut()[dst..dst + len].copy_from_slice(&storage[from..from + len]);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_texture_repeats_with_fractional_origin() {
        let mut target = Pixmap::new(36, 18).unwrap();
        paint(
            &mut target,
            Layer {
                start: [0, 0],
                bounds: Bounds {
                    x: 0.,
                    y: 0.,
                    width: 24.,
                    height: 12.,
                },
                radii: [[0.; 2]; 4],
                tiled: true,
            },
            [1.5, 1.5],
            [8., 6.],
            1.5,
            [1., 0.],
            &[(0., [0., 0., 0., 255.]), (8., [255.; 4])],
        )
        .unwrap();
        let red = |x| target.pixel(x, 2).unwrap().red();
        assert!(red(2) < red(8));
        for x in 0..12 {
            assert_eq!(red(x), red(x + 12));
        }
    }
}
