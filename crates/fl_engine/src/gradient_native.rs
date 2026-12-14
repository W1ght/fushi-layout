//! Windows 原生端：把 Blink 求值后的色标与几何交给 Skia 的渐变着色器
//! （线性、径向 / 同心双圆、扫描），插值色彩空间与色相方法原样传入，开启抖动。
//! 平铺方式与通用端一致：单图块直接着色；对齐的平铺逐图块裁剪后直接着色
//! （抖动保持设备坐标）；其余平铺先录制一张图块图片，由 Skia 的图片着色器重复取样。
use super::color::HueMethod;
use super::layers::{LayerGeometry, Mode};
use super::ramp::SkSpace;
use super::resolve::{Geometry, Resolved};
use crate::frame::skia_contour;
use crate::frame::tiles;
use skia_safe::{
    gradient, surfaces, AlphaType, ClipOp, Color4f, ColorType, FilterMode, ImageInfo, Matrix,
    Paint, PictureRecorder, Rect, Shader, TileMode,
};
use tiny_skia::Pixmap;

/// 逐图块直接着色时的图块数上限，超过后改用图片着色器。
const MAX_DIRECT_TILES: f64 = 1024.;

fn color_space(space: SkSpace) -> gradient::interpolation::ColorSpace {
    use gradient::interpolation::ColorSpace as C;
    match space {
        SkSpace::Destination => C::Destination,
        SkSpace::SrgbLinear => C::SRGBLinear,
        SkSpace::Lab => C::Lab,
        SkSpace::Oklab => C::OKLab,
        SkSpace::Lch => C::LCH,
        SkSpace::Oklch => C::OKLCH,
        SkSpace::Srgb => C::SRGB,
        SkSpace::Hsl => C::HSL,
        SkSpace::Hwb => C::HWB,
        SkSpace::DisplayP3 => C::DisplayP3,
        SkSpace::Rec2020 => C::Rec2020,
        SkSpace::ProphotoRgb => C::ProphotoRGB,
        SkSpace::A98Rgb => C::A98RGB,
    }
}

fn hue_method(hue: HueMethod) -> gradient::interpolation::HueMethod {
    use gradient::interpolation::HueMethod as H;
    match hue {
        HueMethod::Shorter => H::Shorter,
        HueMethod::Longer => H::Longer,
        HueMethod::Increasing => H::Increasing,
        HueMethod::Decreasing => H::Decreasing,
    }
}

/// 图块局部坐标（CSS px）中的着色器；单色时返回 `None`，由调用方用纯色绘制。
fn shader(resolved: &Resolved) -> Option<Shader> {
    let stops = &resolved.stops;
    let colors: Vec<Color4f> = stops
        .colors
        .iter()
        .map(|c| Color4f::new(c[0], c[1], c[2], c[3]))
        .collect();
    let mode = if stops.repeat {
        TileMode::Repeat
    } else {
        TileMode::Clamp
    };
    let spec = gradient::Colors::new(&colors, Some(stops.pos.as_slice()), mode, None);
    let grad = gradient::Gradient::new(
        spec,
        gradient::Interpolation {
            in_premul: gradient::interpolation::InPremul::Yes,
            color_space: color_space(stops.space),
            hue_method: hue_method(stops.hue),
        },
    );
    match resolved.geometry {
        Geometry::Linear { p0, p1 } => {
            gradient::shaders::linear_gradient(((p0[0], p0[1]), (p1[0], p1[1])), &grad, None)
        }
        Geometry::Radial {
            center,
            r0,
            r1,
            aspect,
        } => {
            let mut m = Matrix::translate((center[0], center[1]));
            m.pre_scale((1., 1. / aspect), None);
            m.pre_translate((-center[0], -center[1]));
            let c = (center[0], center[1]);
            if r0 == 0. {
                gradient::shaders::radial_gradient((c, r1), &grad, &m)
            } else {
                gradient::shaders::two_point_conical_gradient((c, r0), (c, r1), &grad, &m)
            }
        }
        Geometry::Conic {
            center,
            rotation,
            start,
            end,
        } => {
            let m = Matrix::rotate_deg_pivot(rotation, (center[0], center[1]));
            gradient::shaders::sweep_gradient((center[0], center[1]), (start, end), &grad, &m)
        }
        Geometry::Solid => None,
    }
}

fn gradient_paint(resolved: &Resolved) -> Paint {
    let mut paint = Paint::default();
    match shader(resolved) {
        Some(s) => {
            paint.set_shader(s).set_dither(true);
        }
        None => {
            let c = resolved.stops.colors.first().copied().unwrap_or([0.; 4]);
            paint.set_color4f(
                Color4f::new(c[0], c[1], c[2], c[3]),
                None::<&skia_safe::ColorSpace>,
            );
        }
    }
    paint
}

fn rect(r: crate::fragments::Rect) -> Rect {
    Rect::from_xywh(r.x as f32, r.y as f32, r.width as f32, r.height as f32)
}

pub(super) fn paint(
    target: &mut Pixmap,
    start: [u32; 2],
    geo: &LayerGeometry,
    dpr: f64,
    resolved: &Resolved,
) -> Result<(), String> {
    let tile = geo.tile;
    let period = [tile.width + geo.space[0], tile.height + geo.space[1]];
    let tiles_needed = (geo.dest.width / period[0]).ceil() * (geo.dest.height / period[1]).ceil();
    let mode = match geo.mode {
        Mode::Wrap if tiles_needed > MAX_DIRECT_TILES => Mode::Texture,
        m => m,
    };
    let direct = gradient_paint(resolved);
    let fill = if mode == Mode::Texture {
        let bounds = Rect::from_wh(period[0] as f32, period[1] as f32);
        let mut recorder = PictureRecorder::new();
        recorder.begin_recording(bounds, false).draw_rect(
            Rect::from_wh(tile.width as f32, tile.height as f32),
            &direct,
        );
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
        direct
    };
    let [ox, oy] = start.map(|n| n as i32);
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
    // 对齐平铺时覆盖绘制区的图块下标范围。
    let span = |lo: f64, len: f64, origin: f64, step: f64| {
        let a = ((lo - origin) / step).floor() as i64;
        let b = ((lo + len - origin) / step).ceil() as i64;
        a..b
    };
    for ([tx, ty], [left, top, right, bottom]) in tiles::regions([ox, oy, ox + w, oy + h]) {
        storage.fill(0);
        {
            let mut surf = surfaces::wrap_pixels(&info, &mut storage, stride, None)
                .ok_or("渐变表面创建失败")?;
            let canvas = surf.canvas();
            canvas.translate((-tx as f32, -ty as f32));
            canvas.scale((dpr as f32, dpr as f32));
            let clip =
                skia_contour::contour(canvas, geo.clip, geo.radii, true).ok_or("渐变轮廓无效")?;
            canvas.reset_matrix();
            canvas.clip_path(&clip, None, true);
            canvas.translate((-tx as f32, -ty as f32));
            canvas.scale((dpr as f32, dpr as f32));
            canvas.clip_rect(rect(geo.dest), ClipOp::Intersect, true);
            match mode {
                Mode::Wrap => {
                    for j in span(geo.dest.y, geo.dest.height, tile.y, tile.height) {
                        for i in span(geo.dest.x, geo.dest.width, tile.x, tile.width) {
                            let cell = crate::fragments::Rect {
                                x: tile.x + i as f64 * tile.width,
                                y: tile.y + j as f64 * tile.height,
                                ..tile
                            };
                            canvas.save();
                            // 不抗锯齿：按像素中心归属图块，与通用端的坐标取模一致。
                            canvas.clip_rect(rect(cell), ClipOp::Intersect, false);
                            canvas.translate((cell.x as f32, cell.y as f32));
                            canvas.draw_paint(&fill);
                            canvas.restore();
                        }
                    }
                }
                _ => {
                    canvas.translate((tile.x as f32, tile.y as f32));
                    canvas.draw_paint(&fill);
                }
            }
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
