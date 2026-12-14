//! fl-display/2 的 `image_rect` 与 `image_pattern`：预处理（SVG 栅格化、子图、mip 层）与
//! 可移植端共用 `images::sampling::prepare`，最终采样交给 Skia，采样选项按 cc
//! `PaintFlags::FilterQualityToSkSamplingOptions` 设置，与 Chromium 软件光栅同一条路径。
use fl_engine::{
    fragments::Rect as Bounds,
    frame::Interpolation,
    images::{
        sampling::{self, Filter, Prepared},
        Image,
    },
};
use skia_safe::{
    canvas::SrcRectConstraint, images, AlphaType, Canvas, ColorType, CubicResampler, Data,
    FilterMode, ImageInfo, Matrix, MipmapMode, Paint, Rect, SamplingOptions, TileMode,
};

/// cc 解码缓存的预缩放，用真实 Skia：`SkPixmap::scalePixels(target, kMedium)`，
/// kMedium 即 `SkSamplingOptions(kLinear, kNearest)`（cc `FilterQualityToSkSamplingOptions`）。
/// 像素按 RGBA8888 预乘直接交给 Skia，逐通道运算与通道顺序无关。
fn skia_scale_pixels(base: &tiny_skia::Pixmap, target: [u32; 2]) -> Option<tiny_skia::Pixmap> {
    let info = |w: u32, h: u32| {
        ImageInfo::new(
            (w as i32, h as i32),
            ColorType::RGBA8888,
            AlphaType::Premul,
            None,
        )
    };
    let src_info = info(base.width(), base.height());
    let mut src_bytes = base.data().to_vec();
    let src = skia_safe::Pixmap::new(&src_info, &mut src_bytes, src_info.min_row_bytes())?;
    let mut out = tiny_skia::Pixmap::new(target[0], target[1])?;
    let dst_info = info(target[0], target[1]);
    let row_bytes = dst_info.min_row_bytes();
    let mut dst = skia_safe::Pixmap::new(&dst_info, out.data_mut(), row_bytes)?;
    let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::Nearest);
    if !src.scale_pixels(&mut dst, sampling) {
        return None;
    }
    drop(dst);
    Some(out)
}

fn sampling_options(filter: Filter) -> SamplingOptions {
    match filter {
        Filter::Nearest => SamplingOptions::new(FilterMode::Nearest, MipmapMode::None),
        Filter::Linear => SamplingOptions::new(FilterMode::Linear, MipmapMode::None),
        Filter::CatmullRom => SamplingOptions::from(CubicResampler::catmull_rom()),
    }
}

/// 预乘 RGBA 位图转为 Skia 原生 N32 图像（与 draw_image 相同的整数 source-over 路径）。
fn skia_image(prepared: &Prepared<'_>) -> Result<skia_safe::Image, String> {
    let bitmap = prepared.bitmap.as_ref();
    let dims = (bitmap.width() as i32, bitmap.height() as i32);
    let mut pixels = bitmap.data().to_vec();
    if ColorType::N32 == ColorType::BGRA8888 {
        for p in pixels.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
    }
    let info = ImageInfo::new_n32(dims, AlphaType::Premul, None);
    images::raster_from_data(&info, Data::new_copy(&pixels), info.min_row_bytes())
        .ok_or_else(|| "Skia 无法创建图像".into())
}

fn rect([x, y, w, h]: [f64; 4]) -> Rect {
    Rect::from_xywh(x as f32, y as f32, w as f32, h as f32)
}

pub(super) fn draw_rect(
    canvas: &Canvas,
    dpr: f64,
    src: &str,
    target: Bounds,
    source: Option<Bounds>,
    quality: Interpolation,
) -> Result<(), String> {
    let image = Image::from_data_url(src)?;
    let Some(p) = sampling::prepare_with(
        &image,
        dpr,
        target,
        source,
        None,
        quality,
        &skia_scale_pixels,
    )?
    else {
        return Ok(());
    };
    let picture = skia_image(&p)?;
    let paint = Paint::default();
    canvas.draw_image_rect_with_sampling_options(
        &picture,
        Some((&rect(p.source), SrcRectConstraint::Fast)),
        rect(p.dst),
        sampling_options(p.filter),
        &paint,
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_pattern(
    canvas: &Canvas,
    dpr: f64,
    src: &str,
    area: Bounds,
    tile: Bounds,
    gap: [f64; 2],
    source: Option<Bounds>,
    quality: Interpolation,
) -> Result<(), String> {
    let image = Image::from_data_url(src)?;
    let Some(p) = sampling::prepare(&image, dpr, area, source, Some((tile, gap)), quality)? else {
        return Ok(());
    };
    let Some(tiling) = p.tiling else {
        return Ok(());
    };
    let picture = skia_image(&p)?;
    let sampling = sampling_options(p.filter);
    let [tx, ty, tw, th] = tiling.tile;
    let [sx, sy, sw, sh] = p.source;
    let save = canvas.save();
    canvas.clip_rect(rect(p.dst), None, Some(false));
    if tiling.gap == [0.; 2] {
        // 无间隙：图像着色器按 kRepeat 回绕，块边缘的插值跨越相邻块。
        let kx = tw / sw;
        let ky = th / sh;
        let mut matrix = Matrix::new_identity();
        matrix.set_scale_translate(
            (kx as f32, ky as f32),
            ((tx - sx * kx) as f32, (ty - sy * ky) as f32),
        );
        if let Some(shader) =
            picture.to_shader((TileMode::Repeat, TileMode::Repeat), sampling, &matrix)
        {
            let mut paint = Paint::default();
            paint.set_shader(shader);
            canvas.draw_rect(rect(p.dst), &paint);
        }
    } else {
        // 有间隙（space）：逐块绘制，块数受上限约束。
        let [ax, ay, aw, ah] = p.dst;
        let [gx, gy] = tiling.gap;
        let (step_x, step_y) = (tw + gx, th + gy);
        let first = |origin: f64, start: f64, step: f64| ((start - origin) / step).floor();
        let (i0, j0) = (first(tx, ax, step_x), first(ty, ay, step_y));
        let (i1, j1) = (
            ((ax + aw - tx) / step_x).ceil(),
            ((ay + ah - ty) / step_y).ceil(),
        );
        if (i1 - i0) * (j1 - j0) > 65536. {
            canvas.restore_to_count(save);
            return Err("平铺块数超出上限".into());
        }
        let paint = Paint::default();
        let mut j = j0;
        while j < j1 {
            let mut i = i0;
            while i < i1 {
                let dst = [tx + i * step_x, ty + j * step_y, tw, th];
                canvas.draw_image_rect_with_sampling_options(
                    &picture,
                    Some((&rect(p.source), SrcRectConstraint::Fast)),
                    rect(dst),
                    sampling,
                    &paint,
                );
                i += 1.;
            }
            j += 1.;
        }
    }
    canvas.restore_to_count(save);
    Ok(())
}
