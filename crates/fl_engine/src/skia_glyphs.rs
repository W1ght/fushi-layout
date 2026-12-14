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
//!
//! 位图字形（CBDT / sbix）不调用 skia-safe 预编译包的 `drawImage`：Chrome 的 Skia 带
//! `SK_ENABLE_LEGACY_SHADERCONTEXT`，PNG 缩放走 `SkBitmapProcState` 定点采样，预编译包的配置
//! 未必相同。字形图由 `bitmap_scale` 按 Chrome 的实现逐位生成（与 Linux 端共用），
//! 再经下面的 `argb` / `a8` 以精灵贴入。
use crate::colr::ColorImage;
use crate::glyph_mask::{blend_lcd, MaskSink};
use skia_safe::{images, AlphaType, Canvas, Color, ColorType, Data, Image, ImageInfo, Paint};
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
