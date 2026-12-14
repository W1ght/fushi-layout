//! 线性渐变圆角矩形的受限矢量路径。外层视口与圆角轮廓分别裁剪，
//! 让阴影、非白底和分数 DPR 交点只经历一次颜色合成。
use super::{Bounds, VectorImage};
use resvg::usvg;
use skia_safe::{
    gradient, Canvas, ClipOp, Color4f, FilterMode, Paint, PictureRecorder, Rect, TileMode,
};

#[path = "skia_ramp.rs"]
mod ramp;

pub(super) fn draw(
    canvas: &Canvas,
    img: &VectorImage,
    rect: Bounds,
    dpr: f64,
) -> Result<bool, String> {
    let tree = &img.tree;
    let [usvg::Node::Path(path)] = tree.root().children() else {
        return Ok(false);
    };
    let Some(fill) = path.fill() else {
        return Ok(false);
    };
    let usvg::Paint::LinearGradient(g) = fill.paint() else {
        return Ok(false);
    };
    let Some(radius) = img
        .rounded_rects
        .get(path.id())
        .copied()
        .or_else(|| img.rectangles.contains(path.id()).then_some([0.; 2]))
    else {
        return Ok(false);
    };
    let size = tree.size();
    let bb = path.bounding_box();
    // usvg 的圆角转换会令包围盒在轴切点处有 f32 舍入残差。
    // 只接管视口四周延伸等宽且渐变覆盖完整高度的矩形，其余整图走通用解码。
    let inset = -bb.left();
    let close = |x: f32, y: f32| (x - y).abs() <= f32::EPSILON * size.width().max(size.height());
    let repeat = g.spread_method() == usvg::SpreadMethod::Repeat;
    if !path.is_visible()
        || path.stroke().is_some()
        || tree.root().should_isolate()
        || !path.abs_transform().is_identity()
        || !g.transform().is_identity()
        || !path.rendering_mode().use_shape_antialiasing()
        || fill.opacity().get() != 1.
        || (inset < 0. && !close(inset, 0.))
        || !close(-bb.top(), inset)
        || !close(bb.right() - inset, size.width())
        || !close(bb.bottom() - inset, size.height())
        || g.x1() != g.x2()
        || g.y1() != 0.
        || g.y2() != size.height()
        || (!repeat && g.spread_method() != usvg::SpreadMethod::Pad)
        || g.stops().iter().any(|s| s.opacity().get() != 1.)
        || g.stops()
            .windows(2)
            .any(|s| s[0].offset().get() >= s[1].offset().get())
    {
        return Ok(false);
    }
    let stops: Vec<_> = g.stops().iter().map(|s| s.offset().get()).collect();
    let colors: Vec<_> = g
        .stops()
        .iter()
        .map(|s| {
            let c = s.color();
            Color4f::new(
                f32::from(c.red) / 255.,
                f32::from(c.green) / 255.,
                f32::from(c.blue) / 255.,
                1.,
            )
        })
        .collect();
    let gradient = gradient::Gradient::new(
        gradient::Colors::new(&colors, Some(&stops), TileMode::Clamp, None),
        gradient::Interpolation {
            in_premul: gradient::interpolation::InPremul::Yes,
            color_space: gradient::interpolation::ColorSpace::SRGB,
            ..Default::default()
        },
    );
    let matrix = skia_safe::Matrix::translate((rect.x as f32, rect.y as f32));
    let Some(shader) = gradient::shaders::linear_gradient(
        ((0., 0.), (0., rect.height as f32)),
        &gradient,
        (!repeat).then_some(&matrix),
    ) else {
        return Ok(false);
    };
    let mut paint = Paint::default();
    paint.set_shader(shader).set_dither(true);
    let tile = Rect::from_wh(rect.width as f32, rect.height as f32);
    if repeat {
        let mut recorder = PictureRecorder::new();
        recorder
            .begin_recording(tile, false)
            .draw_rect(tile, &paint);
        let picture = recorder
            .finish_recording_as_picture(None)
            .ok_or("渐变录制失败")?;
        paint
            .set_shader(picture.to_shader(
                (TileMode::Repeat, TileMode::Repeat),
                FilterMode::Linear,
                Some(&matrix),
                None,
            ))
            .set_dither(false);
    }
    let expanded = !close(inset, 0.);
    paint.set_anti_alias(expanded);
    let ox = if expanded {
        f64::from(inset / size.width()) * rect.width
    } else {
        0.
    };
    let oy = if expanded {
        f64::from(inset / size.height()) * rect.height
    } else {
        0.
    };
    let clip = Bounds {
        x: rect.x - ox,
        y: rect.y - oy,
        width: rect.width + 2. * ox,
        height: rect.height + 2. * oy,
    };
    let rx = (f64::from(radius[0]) / f64::from(size.width()) * rect.width).min(clip.width * 0.5);
    let ry = (f64::from(radius[1]) / f64::from(size.height()) * rect.height).min(clip.height * 0.5);
    let limits = Rect::from_xywh(
        (clip.x * dpr) as f32,
        (clip.y * dpr) as f32,
        (clip.width * dpr) as f32,
        (clip.height * dpr) as f32,
    );
    let sampler = ramp::Sampler::new(rect, dpr, &colors, &stops, repeat);
    super::super::skia_controls::paint_tiles(canvas, limits, |c, region| {
        let exact = region.and_then(|r| sampler.as_ref()?.paint(r, expanded));
        let paint = exact.as_ref().unwrap_or(&paint);
        let save = c.save();
        c.scale((dpr as f32, dpr as f32));
        if rx > 0. && ry > 0. {
            super::super::skia_border::clip_contour(
                c,
                clip,
                [[rx, ry]; 4],
                ClipOp::Intersect,
                false,
            );
        } else if !expanded {
            c.clip_rect(
                Rect::from_xywh(
                    rect.x as f32,
                    rect.y as f32,
                    rect.width as f32,
                    rect.height as f32,
                ),
                None,
                true,
            );
        }
        if expanded {
            c.draw_rect(
                Rect::from_xywh(
                    rect.x as f32,
                    rect.y as f32,
                    rect.width as f32,
                    rect.height as f32,
                ),
                paint,
            );
        } else {
            c.draw_paint(paint);
        }
        c.restore_to_count(save);
    })?;
    Ok(true)
}
