//! 本项目锁定的 Windows Chrome 158 实测为 256 像素分块，四周各有 1 个设备像素的采样余量。
//! 步长和边缘处理参考 https://github.com/chromium/chromium/blob/main/cc/base/tiling_data.cc
//! 同一圆角穿过块边界时，Skia 的边缘细分和在整张视口一次性绘制时可能不同。
//! 为触及分界或远离原点的圆角重放局部绘制，复用固定大小的 N32 暂存区。
use skia_safe::{surfaces, AlphaType, Canvas, ImageInfo, Rect};

#[path = "skia_tiles.rs"]
mod tiles;
use tiles::SIDE;

pub(super) fn paint(canvas: &Canvas, rect: Rect, draw: impl Fn(&Canvas)) -> Result<(), String> {
    paint_tiles(canvas, rect, |c, _| draw(c))
}

pub(super) fn paint_tiles(
    canvas: &Canvas,
    rect: Rect,
    draw: impl Fn(&Canvas, Option<[i32; 4]>),
) -> Result<(), String> {
    let Some(clip) = canvas.device_clip_bounds() else {
        return Ok(());
    };
    let x0 = (rect.left.floor() as i32).max(clip.left);
    let y0 = (rect.top.floor() as i32).max(clip.top);
    let x1 = (rect.right.ceil() as i32).min(clip.right);
    let y1 = (rect.bottom.ceil() as i32).min(clip.bottom);
    if x0 >= x1 || y0 >= y1 {
        return Ok(());
    }
    // 子图层和复杂裁剪由原画布负责，不能用像素回写绕开它们。
    if canvas.save_count() != 1
        || !canvas.is_clip_rect()
        // 即使完全位于一个分块内，局部原点也会影响圆弧浮点细分。只有首块可以原地绘制。
        || (tiles::index(x1 - 1) == 0 && tiles::index(y1 - 1) == 0)
    {
        let first = (canvas.save_count() == 1 && canvas.is_clip_rect()).then_some([0, 0, x1, y1]);
        draw(canvas, first);
        return Ok(());
    }
    let info = ImageInfo::new_n32((SIDE, SIDE), AlphaType::Opaque, None);
    let stride = info.min_row_bytes();
    let mut storage = vec![0u8; stride * SIDE as usize];
    for ([x, y], [left, top, right, bottom]) in tiles::regions([x0, y0, x1, y1]) {
        let part = info.with_dimensions((right - left, bottom - top));
        let offset = ((top - y) as usize) * stride + ((left - x) as usize) * 4;
        if !canvas.read_pixels(&part, &mut storage[offset..], stride, (left, top)) {
            return Err("控件绘制读取目标像素失败".into());
        }
        {
            let mut surface = surfaces::wrap_pixels(&info, &mut storage, stride, None)
                .ok_or("无法分配控件栅格块")?;
            let target = surface.canvas();
            target.translate((-x as f32, -y as f32));
            draw(target, Some([x, y, right - x, bottom - y]));
        }
        if !canvas.write_pixels(&part, &storage[offset..], stride, (left, top)) {
            return Err("控件绘制回写像素失败".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{draw_centered_stroke, Bounds, Command};
    use super::*;
    use skia_safe::{Color, Paint};
    use std::cell::Cell;

    #[test]
    fn overlapping_sampling_margins_do_not_composite_twice() {
        let info = ImageInfo::new_n32((533, 529), AlphaType::Opaque, None);
        let mut surface = surfaces::raster(&info, None, None).unwrap();
        let canvas = surface.canvas();
        canvas.clear(Color::WHITE);
        let mut brush = Paint::default();
        brush.set_color(Color::from_argb(130, 81, 101, 204));
        let region = Rect::new(12., 17., 530., 520.);
        let n = Cell::new(0);
        paint(canvas, region, |tile| {
            n.set(n.get() + 1);
            tile.draw_rect(region, &brush);
        })
        .unwrap();
        assert_eq!(n.get(), 9);
        let mut data = vec![0; info.compute_min_byte_size()];
        assert!(canvas.read_pixels(&info, &mut data, info.min_row_bytes(), (0, 0)));
        let pixel = |x: usize, y: usize| &data[4 * (y * 533 + x)..4 * (y * 533 + x + 1)];
        assert_ne!(pixel(12, 17), pixel(0, 0));
        for y in 0..529 {
            for x in 0..533 {
                let inside = (12..530).contains(&x) && (17..520).contains(&y);
                let expected = if inside { pixel(12, 17) } else { pixel(0, 0) };
                assert_eq!(pixel(x, y), expected, "位置 {x},{y}");
            }
        }
    }

    #[test]
    fn clip_and_layer_stay_on_their_own_canvas() {
        let info = ImageInfo::new_n32((600, 20), AlphaType::Opaque, None);
        let mut surface = surfaces::raster(&info, None, None).unwrap();
        let canvas = surface.canvas();
        let save = canvas.save();
        canvas.clip_rect(Rect::new(10., 3., 530., 11.), None, true);
        let n = Cell::new(0);
        paint(canvas, Rect::new(-20., 2., 580., 20.), |dst| {
            assert!(std::ptr::eq(dst, canvas));
            n.set(n.get() + 1);
        })
        .unwrap();
        assert_eq!(n.get(), 1);
        canvas.restore_to_count(save);
    }

    #[test]
    fn only_concentric_fill_then_stroke_is_a_control() {
        let info = ImageInfo::new_n32((600, 100), AlphaType::Opaque, None);
        let mut surface = surfaces::raster(&info, None, None).unwrap();
        let canvas = surface.canvas();
        let outer = Bounds {
            x: 22.,
            y: 7.,
            width: 244.,
            height: 30.,
        };
        let inner = Bounds {
            x: 22.5,
            y: 7.5,
            width: 243.,
            height: 29.,
        };
        let pair = |center, r, w| {
            [
                Command::Box {
                    rect: center,
                    radii: [[r; 2]; 4],
                    widths: None,
                    color: [239, 239, 239, 255],
                    bleed: None,
                    transformed: false,
                    source: None,
                },
                Command::Box {
                    rect: outer,
                    radii: [[2.5; 2]; 4],
                    widths: Some(w),
                    color: [118, 118, 118, 255],
                    bleed: None,
                    transformed: false,
                    source: None,
                },
            ]
        };
        assert!(draw_centered_stroke(canvas, 1.5, &pair(inner, 2., [1.; 4])).unwrap());
        assert!(!draw_centered_stroke(canvas, 1.5, &pair(outer, 2.5, [1.; 4])).unwrap());
        assert!(!draw_centered_stroke(canvas, 1.5, &pair(inner, 2., [1., 2., 1., 2.])).unwrap());
        assert!(!draw_centered_stroke(canvas, 1.5, &pair(inner, 1., [1.; 4])).unwrap());
    }
}
