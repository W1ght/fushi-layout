//! windows-skia 端的 Fontations 字形：Windows Chrome 158 的 Blink `WebFontTypefaceFactory`
//! 把一部分网页字体交给 Skia 的 Fontations 后端而不是 DirectWrite。
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/platform/fonts/web_font_typeface_factory.cc
//!
//! 规则按顺序匹配，第一条命中即决定后端（`FontFormatCheck` 只看文件里第 0 个字体）：
//! CBDT+CBLC、COLRv1、sbix、CFF2、avar2 → Fontations；可变 COLRv0、可变字体、COLRv0 → DirectWrite
//! （Windows 10 1709 起的 DirectWrite 支持变体）；其余普通字体也是 DirectWrite。
//!
//! skia-safe 的预编译包不带 Fontations 字体工厂，这里复用 `glyph_mask` 的 skrifa 管线出蒙版
//! （Windows 的 hinting 与 gamma 参数），再交回 Skia 画布：A8 与 ARGB 字形图经 `drawImage`
//! 走 Skia 自己的蒙版 / 精灵 blitter（与文字绘制同一组 blitter，裁剪和图层由 Skia 负责）；
//! LCD16 没有公开的 Skia 入口，只在不透明的底层画布上出现，读回目标像素后按 `blend_lcd16`
//! 逐通道混合，再整块贴回。
use crate::bitmap_glyph::{BitmapGlyph, Pixels};
use crate::colr::ColorImage;
use crate::glyph_mask::{blend_lcd, BitmapPlace, MaskSink};
use skia_safe::{
    images, surfaces, AlphaType, Canvas, Color, ColorType, Data, FilterMode, Image, ImageInfo,
    Matrix, MipmapMode, Paint, Rect, SamplingOptions,
};
use skrifa::raw::types::Tag;
use skrifa::raw::{FileRef, TableProvider};

/// `WebFontTypefaceFactory::CreateTypeface` 在 Windows 上是否把这份字体文件交给 Fontations。
pub(super) fn fontations_routed(data: &[u8]) -> bool {
    let font = match FileRef::new(data) {
        Ok(FileRef::Font(font)) => font,
        Ok(FileRef::Collection(collection)) => match collection.get(0) {
            Ok(font) => font,
            Err(_) => return false,
        },
        Err(_) => return false,
    };
    let has = |tag: &[u8; 4]| font.table_data(Tag::new(tag)).is_some();
    let colr_version = font.colr().ok().map(|c| c.version());
    // `FontFormatAvar2` 在 Chrome 158 为 stable。
    let avar2 = font.avar().ok().is_some_and(|a| a.version().major >= 2);
    (has(b"CBDT") && has(b"CBLC"))
        || colr_version == Some(1)
        || has(b"sbix")
        || has(b"CFF2")
        || avar2
}

/// 画到 Skia 画布上的蒙版去处。调用方只在没有透明图层时让 `glyph_mask` 出 LCD 蒙版。
pub(super) struct SkiaSink<'c> {
    pub(super) canvas: &'c Canvas,
}

fn mask_paint([r, g, b, a]: [u8; 4]) -> Paint {
    let mut p = Paint::default();
    p.set_color(Color::from_argb(a, r, g, b));
    p
}

impl SkiaSink<'_> {
    /// 在设备坐标 `(left, top)` 以整数平移贴图，不受画布当前矩阵影响。
    fn sprite(&self, image: &Image, left: i64, top: i64, paint: Option<&Paint>) {
        let save = self.canvas.save();
        self.canvas.reset_matrix();
        self.canvas
            .draw_image(image, (left as f32, top as f32), paint);
        self.canvas.restore_to_count(save);
    }
}

/// 位图字形缩放进字形图时的矩阵（`generateMetrics`：剩余矩阵 · 外层偏移 · 缩放 · 图内偏移 ·
/// sbix 左下角原点，最后后乘次像素平移）。
fn bitmap_bounds(
    glyph: &BitmapGlyph<'_>,
    image: (i32, i32),
    ppem: f32,
    upem: u16,
    remaining: [f32; 4],
    offset: [f32; 2],
) -> Option<[i32; 4]> {
    if upem == 0 || glyph.metrics.ppem_y <= 0. {
        return None;
    }
    let m = &glyph.metrics;
    let [m0, m1, m2, m3] = remaining;
    let image_to_size = ppem / m.ppem_y;
    let units_to_size = ppem / f32::from(upem);
    let height_adjustment = if m.origin_bottom_left {
        image.1 as f32
    } else {
        0.
    };
    let mut matrix = Matrix::new_all(m0, m2, 0., m1, m3, 0., 0., 0., 1.);
    matrix
        .pre_translate((m.bearing_x * units_to_size, -m.bearing_y * units_to_size))
        .pre_scale((image_to_size, image_to_size), None)
        .pre_translate((m.inner_bearing_x, -m.inner_bearing_y))
        .pre_translate((0., -height_adjustment))
        .post_translate((offset[0], offset[1]));
    let (r, _) = matrix.map_rect(Rect::from_wh(image.0 as f32, image.1 as f32));
    // `SkRect::roundOut`。
    let b = [
        r.left.floor() as i32,
        r.top.floor() as i32,
        r.right.ceil() as i32,
        r.bottom.ceil() as i32,
    ];
    (b[0] < b[2] && b[1] < b[3]).then_some(b)
}

/// 位图字形的源图：PNG 经 Skia 解码，A8 蒙版直接作为 Alpha8 图。
fn source_image(glyph: &BitmapGlyph<'_>) -> Option<Image> {
    match &glyph.pixels {
        Pixels::Png(data) => Image::from_encoded(Data::new_copy(data)),
        Pixels::Alpha {
            data,
            width,
            height,
        } => {
            let info = ImageInfo::new_a8((*width as i32, *height as i32));
            images::raster_from_data(&info, Data::new_copy(data), *width as usize)
        }
    }
}

impl MaskSink for SkiaSink<'_> {
    fn lcd(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        masks: &[[u32; 3]],
        color: [u8; 4],
    ) -> Result<(), String> {
        if width == 0 || masks.is_empty() || masks.iter().all(|m| *m == [0; 3]) {
            return Ok(());
        }
        let rows = masks.len() / width;
        let base = self.canvas.base_layer_size();
        let x0 = left.max(0);
        let y0 = top.max(0);
        let x1 = (left + width as i64).min(i64::from(base.width));
        let y1 = (top + rows as i64).min(i64::from(base.height));
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let info = ImageInfo::new(
            (w as i32, h as i32),
            ColorType::RGBA8888,
            AlphaType::Premul,
            None,
        );
        let stride = w * 4;
        let mut pixels = vec![0_u8; stride * h];
        if !self
            .canvas
            .read_pixels(&info, &mut pixels, stride, (x0 as i32, y0 as i32))
        {
            return Err("LCD 文字读取目标像素失败".into());
        }
        for row in 0..h {
            let src_row = (y0 - top) as usize + row;
            for col in 0..w {
                let mask = masks[src_row * width + (x0 - left) as usize + col];
                if mask == [0; 3] {
                    continue;
                }
                let i = row * stride + col * 4;
                blend_lcd(&mut pixels[i..i + 4], color, mask);
            }
        }
        let image = images::raster_from_data(&info, Data::new_copy(&pixels), stride)
            .ok_or("无法创建 LCD 文字图")?;
        // 不透明整块贴回：裁剪内逐像素等于混合结果，抗锯齿裁剪边缘按覆盖率与原像素插值。
        self.sprite(&image, x0, y0, None);
        Ok(())
    }

    fn a8(
        &mut self,
        left: i64,
        top: i64,
        width: usize,
        coverage: &[u8],
        color: [u8; 4],
    ) -> Result<(), String> {
        if width == 0 || coverage.is_empty() {
            return Ok(());
        }
        let rows = coverage.len() / width;
        let info = ImageInfo::new_a8((width as i32, rows as i32));
        let image = images::raster_from_data(&info, Data::new_copy(coverage), width)
            .ok_or("无法创建 A8 文字图")?;
        // Alpha8 图在整数平移下走 `drawBitmapAsMask` → `blitMask`，与 A8 字形蒙版同一 blitter。
        self.sprite(&image, left, top, Some(&mask_paint(color)));
        Ok(())
    }

    fn argb(&mut self, image: &ColorImage, paint_alpha: u8) -> Result<(), String> {
        if image.width == 0 || image.pixels.is_empty() {
            return Ok(());
        }
        let rows = image.pixels.len() / 4 / image.width;
        let info = ImageInfo::new(
            (image.width as i32, rows as i32),
            ColorType::RGBA8888,
            AlphaType::Premul,
            None,
        );
        let sprite =
            images::raster_from_data(&info, Data::new_copy(&image.pixels), image.width * 4)
                .ok_or("无法创建彩色字形图")?;
        // ARGB 字形蒙版按精灵以 paint alpha 调制（`S32A_Opaque` / `S32A_Blend`）。
        let mut paint = Paint::default();
        paint.set_alpha(paint_alpha);
        self.sprite(&sprite, image.left, image.top, Some(&paint));
        Ok(())
    }

    fn supports_bitmaps(&self) -> bool {
        true
    }

    /// `generateBitmapImage`：清零的字形图上平移 `(-left, -top)`、乘剩余矩阵与次像素平移，
    /// 再按外层偏移、缩放、图内偏移以线性过滤（最近 mipmap）画源图。PNG 出 ARGB，单色 strike 出 A8。
    fn bitmap(&mut self, glyph: &BitmapGlyph<'_>, place: &BitmapPlace) -> Result<(), String> {
        let Some(source) = source_image(glyph) else {
            return Ok(());
        };
        let Some([left, top, right, bottom]) = bitmap_bounds(
            glyph,
            (source.width(), source.height()),
            place.ppem,
            place.upem,
            place.remaining,
            place.offset,
        ) else {
            return Ok(());
        };
        let argb = matches!(glyph.pixels, Pixels::Png(_));
        let dims = (right - left, bottom - top);
        let info = if argb {
            ImageInfo::new_n32_premul(dims, None)
        } else {
            ImageInfo::new_a8(dims)
        };
        let mut surface = surfaces::raster(&info, None, None).ok_or("无法分配位图字形图")?;
        {
            let target = surface.canvas();
            target.translate((-left as f32, -top as f32));
            target.clear(Color::TRANSPARENT);
            let [m0, m1, m2, m3] = place.remaining;
            target.concat(&Matrix::new_all(m0, m2, 0., m1, m3, 0., 0., 0., 1.));
            target.translate((place.offset[0], place.offset[1]));
            let m = &glyph.metrics;
            let image_to_size = place.ppem / m.ppem_y;
            let units_to_size = place.ppem / f32::from(place.upem);
            target.translate((m.bearing_x * units_to_size, -m.bearing_y * units_to_size));
            target.scale((image_to_size, image_to_size));
            target.translate((m.inner_bearing_x, -m.inner_bearing_y));
            let height_adjustment = if m.origin_bottom_left {
                source.height() as f32
            } else {
                0.
            };
            target.translate((0., -height_adjustment));
            target.draw_image_with_sampling_options(
                &source,
                (0., 0.),
                SamplingOptions::new(FilterMode::Linear, MipmapMode::Nearest),
                None,
            );
        }
        let image = surface.image_snapshot();
        let x = place.origin[0] + i64::from(left);
        let y = place.origin[1] + i64::from(top);
        if argb {
            let mut paint = Paint::default();
            paint.set_alpha(place.color[3]);
            self.sprite(&image, x, y, Some(&paint));
        } else {
            // 位图 A8 不经预混表（`SkScalerContext` 只对路径蒙版做 gamma 预混）。
            self.sprite(&image, x, y, Some(&mask_paint(place.color)));
        }
        Ok(())
    }

    fn bitmap_top(&mut self, glyph: &BitmapGlyph<'_>, ppem: f32, upem: u16) -> Option<f32> {
        let source = source_image(glyph)?;
        let [_, top, _, _] = bitmap_bounds(
            glyph,
            (source.width(), source.height()),
            ppem,
            upem,
            [1., 0., 0., 1.],
            [0., 0.],
        )?;
        Some(top as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_fonts_stay_on_directwrite() {
        // 不是字体文件：FontFormatCheck 解析失败，按普通字体交给系统后端。
        assert!(!fontations_routed(b"not a font"));
    }
}
