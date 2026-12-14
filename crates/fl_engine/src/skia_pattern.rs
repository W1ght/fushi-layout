//! 横向平铺的单色 SVG 图案。只有一个无变换矩形和一条纯色描边时才走该分支。
//! 其余图案仍由原有受限 SVG 渲染器处理。
use super::{Bounds, VectorImage};
use resvg::usvg;
use skia_safe::{
    color_filters, paint, BlendMode, Canvas, Color, FilterMode, Paint, PathBuilder, Picture,
    PictureRecorder, Rect, TileMode,
};
use tiny_skia::PathSegment;

struct Mask {
    path: tiny_skia::Path,
    size: Rect,
    width: f32,
    miter: f32,
    antialias: bool,
    picture: Picture,
    repeat: Option<([i32; 3], skia_safe::Image)>,
}

impl Mask {
    /// 非整数像素的周期若存在短小的整数倍，先展开为一个完整的设备像素周期。
    /// 最近邻采样在半像素接缝上可能取到另一端的纹素，例如 1.5 倍下重复两次后
    /// 才回到相同相位。每个周期仍按原始精度栅格化，不拉伸贝塞尔曲线。
    fn periodic_shader(&mut self, sx: f32, sy: f32) -> Option<skia_safe::Shader> {
        use skia_safe::{surfaces, Matrix};
        let (w, h) = (self.size.width(), self.size.height());
        let pitch = f64::from(w * sx);
        if pitch.fract() == 0. {
            return None;
        }
        // 限定离屏纹理与重复次数。找不到短周期时直接复用录制的 Picture。
        let count = (2..=8).find(|&n| (pitch * f64::from(n)).fract() == 0.)?;
        let pw = pitch.ceil() as i32;
        let ph = (h * sy).ceil() as i32;
        if pw <= 0 || ph <= 0 || pw * count > 4096 || ph > 4096 {
            return None;
        }
        let key = [pw, ph, count];
        if self.repeat.as_ref().is_none_or(|(k, _)| *k != key) {
            let mut surface = surfaces::raster_n32_premul((pw * count, ph))?;
            let c = surface.canvas();
            c.clear(Color::TRANSPARENT);
            for i in 0..count {
                let save = c.save();
                c.translate(((i * pw) as f32, 0.));
                c.clip_rect(Rect::from_wh(pw as f32, ph as f32), None, false);
                c.scale((pw as f32 / w, ph as f32 / h));
                c.draw_picture(&self.picture, None, None);
                c.restore_to_count(save);
            }
            self.repeat = Some((key, surface.image_snapshot()));
        }
        self.repeat.as_ref()?.1.to_shader(
            (TileMode::Repeat, TileMode::Decal),
            FilterMode::Nearest,
            Some(&Matrix::scale((w / pw as f32, h / ph as f32))),
        )
    }
}

/// 缓存只活到本帧结束。分段裁剪与同宽度的其他颜色无需重新录制。
#[derive(Default)]
pub(crate) struct Cache(Option<Mask>);

impl Cache {
    fn mask(&mut self, path: &usvg::Path, stroke: &usvg::Stroke, size: Rect) -> Option<&mut Mask> {
        let width = stroke.width().get();
        let miter = stroke.miterlimit().get();
        let antialias = path.rendering_mode().use_shape_antialiasing();
        if !self.0.as_ref().is_some_and(|m| {
            m.size == size
                && m.width == width
                && m.miter == miter
                && m.antialias == antialias
                && &m.path == path.data()
        }) {
            let mut brush = Paint::default();
            brush
                .set_anti_alias(antialias)
                .set_style(paint::Style::Stroke)
                .set_stroke_miter(miter)
                .set_stroke_width(width)
                .set_color(Color::BLACK);
            let mut builder = PathBuilder::new();
            for seg in path.data().segments() {
                match seg {
                    PathSegment::MoveTo(p) => builder.move_to((p.x, p.y)),
                    PathSegment::LineTo(p) => builder.line_to((p.x, p.y)),
                    PathSegment::QuadTo(a, b) => builder.quad_to((a.x, a.y), (b.x, b.y)),
                    PathSegment::CubicTo(a, b, c) => {
                        builder.cubic_to((a.x, a.y), (b.x, b.y), (c.x, c.y))
                    }
                    PathSegment::Close => builder.close(),
                };
            }
            let mut recorder = PictureRecorder::new();
            recorder
                .begin_recording(size, false)
                .draw_path(&builder.detach(), &brush);
            self.0 = Some(Mask {
                path: path.data().clone(),
                size,
                width,
                miter,
                antialias,
                picture: recorder.finish_recording_as_picture(None)?,
                repeat: None,
            });
        }
        self.0.as_mut()
    }

    pub(crate) fn draw(
        &mut self,
        canvas: &Canvas,
        img: &VectorImage,
        rect: Bounds,
        dpr: f64,
    ) -> Option<()> {
        let tree = &img.tree;
        let [usvg::Node::Path(area)] = tree.root().children() else {
            return None;
        };
        if tree.root().should_isolate()
            || !area.is_visible()
            || area.stroke().is_some()
            || !area.abs_transform().is_identity()
        {
            return None;
        }
        let fill = area.fill()?;
        let usvg::Paint::Pattern(pattern) = fill.paint() else {
            return None;
        };
        if !pattern.transform().is_identity() || pattern.root().should_isolate() {
            return None;
        }
        let [usvg::Node::Path(path)] = pattern.root().children() else {
            return None;
        };
        if path.fill().is_some() || !path.is_visible() || !path.abs_transform().is_identity() {
            return None;
        }
        let stroke = path.stroke()?;
        let usvg::Paint::Color(color) = stroke.paint() else {
            return None;
        };
        if stroke.dasharray().is_some()
            || stroke.linecap() != usvg::LineCap::Butt
            || stroke.linejoin() != usvg::LineJoin::Miter
        {
            return None;
        }
        let mut segments = area.data().segments();
        let Some(PathSegment::MoveTo(a)) = segments.next() else {
            return None;
        };
        let Some(PathSegment::LineTo(b)) = segments.next() else {
            return None;
        };
        let Some(PathSegment::LineTo(c)) = segments.next() else {
            return None;
        };
        let Some(PathSegment::LineTo(d)) = segments.next() else {
            return None;
        };
        if !matches!(segments.next(), Some(PathSegment::Close))
            || segments.next().is_some()
            || a.x != d.x
            || b.x != c.x
            || a.y != b.y
            || c.y != d.y
        {
            return None;
        }
        let bounds = area.bounding_box();
        let tile = pattern.rect();
        let pixel_w = (rect.width * dpr) as f32;
        let pixel_h = (rect.height * dpr) as f32;
        let scale_x = pixel_w / tree.size().width();
        let scale_y = pixel_h / tree.size().height();
        let w = tile.width();
        let h = tile.height();
        // 不为异常缩放和过大的瓦片录制隐式纹理。
        if bounds.left() != tile.x()
            || bounds.top() != tile.y()
            || bounds.height() != h
            || !(1.0..=1024.).contains(&w)
            || !(1.0..=1024.).contains(&h)
            || !(0.0..=4096.).contains(&(w * scale_x))
            || !(0.0..=4096.).contains(&(h * scale_y))
        {
            return None;
        }
        let mask_rect = Rect::from_wh(w, h);
        let mask = self.mask(path, stroke, mask_rect)?;
        let alpha = (255. * stroke.opacity().get() * fill.opacity().get()).round() as u8;
        let mut paint = Paint::default();
        let shader = mask.periodic_shader(scale_x, scale_y).unwrap_or_else(|| {
            mask.picture.to_shader(
                (TileMode::Repeat, TileMode::Decal),
                FilterMode::Nearest,
                None,
                Some(&mask_rect),
            )
        });
        paint
            .set_anti_alias(area.rendering_mode().use_shape_antialiasing())
            .set_shader(shader)
            .set_color_filter(color_filters::blend(
                Color::from_argb(alpha, color.red, color.green, color.blue),
                BlendMode::SrcIn,
            )?);
        let x = (rect.x * dpr) as f32;
        let y = (rect.y * dpr) as f32;
        let save = canvas.save();
        // 透明蒙版末行按半开区间采样；像素中心恰在下边沿时位于图案之外。
        let bottom = (y + pixel_h - 0.5).ceil();
        canvas.clip_rect(Rect::new(x, y, x + pixel_w, bottom), None, false);
        canvas.translate((
            (rect.x * dpr + f64::from(tile.x()) * f64::from(scale_x)) as f32,
            (rect.y * dpr + f64::from(tile.y()) * f64::from(scale_y)) as f32,
        ));
        canvas.scale((scale_x, scale_y));
        canvas.draw_rect(Rect::from_wh(bounds.width(), bounds.height()), &paint);
        canvas.restore_to_count(save);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use fl_engine::images::Image;
    use skia_safe::surfaces;

    fn sample(color: &str, width: u8) -> VectorImage {
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="12"><defs><pattern id="ink" patternUnits="userSpaceOnUse" width="8" height="12"><path d="M-8 6C-4 10 -4 2 0 6C4 10 4 2 8 6C12 10 12 2 16 6" fill="none" stroke="{color}" stroke-width="{width}"/></pattern></defs><rect width="48" height="12" fill="url(#ink)"/></svg>"##
        );
        let uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(svg));
        Image::from_data_url(&uri)
            .unwrap()
            .vector_tree([48, 12], [48., 12.])
            .unwrap()
            .unwrap()
    }

    #[test]
    fn fractional_period_is_reused_until_resolution_changes() {
        let mut cache = Cache::default();
        let mut surface = surfaces::raster_n32_premul((96, 24)).unwrap();
        let bounds = Bounds {
            x: 0.,
            y: 0.,
            width: 48.,
            height: 12.,
        };
        let image = sample("red", 2);
        // 8 CSS 像素以 1.5625 缩放，12.5 个设备像素一个周期。
        cache
            .draw(surface.canvas(), &image, bounds, 1.5625)
            .unwrap();
        let (key, first) = cache.0.as_ref().unwrap().repeat.as_ref().unwrap();
        assert_eq!(*key, [13, 19, 2]);
        let id = first.unique_id();
        cache
            .draw(surface.canvas(), &sample("blue", 2), bounds, 1.5625)
            .unwrap();
        assert_eq!(
            id,
            cache
                .0
                .as_ref()
                .unwrap()
                .repeat
                .as_ref()
                .unwrap()
                .1
                .unique_id()
        );
        cache
            .draw(surface.canvas(), &image, bounds, 1.28125)
            .unwrap();
        assert_eq!(
            cache.0.as_ref().unwrap().repeat.as_ref().unwrap().0,
            [11, 16, 4]
        );
    }

    #[test]
    fn same_geometry_reuses_mask_without_caching_color() {
        let mut surface = surfaces::raster_n32_premul((48, 12)).unwrap();
        let bounds = Bounds {
            x: 0.,
            y: 0.,
            width: 48.,
            height: 12.,
        };
        let mut cache = Cache::default();
        for color in ["red", "blue"] {
            let id = cache.0.as_ref().map(|v| v.picture.unique_id());
            let canvas = surface.canvas();
            canvas.clear(Color::TRANSPARENT);
            cache.draw(canvas, &sample(color, 2), bounds, 1.).unwrap();
            if let Some(before) = id {
                assert_eq!(cache.0.as_ref().unwrap().picture.unique_id(), before);
            }
            let pixels = surface.peek_pixels().unwrap();
            let ink = pixels.get_color((0, 6));
            assert!(ink.a() > 0);
            assert_eq!(ink.r() > ink.b(), color == "red");
        }
        let before = cache.0.as_ref().unwrap().picture.unique_id();
        cache
            .draw(surface.canvas(), &sample("blue", 3), bounds, 1.)
            .unwrap();
        assert_ne!(cache.0.as_ref().unwrap().picture.unique_id(), before);
    }
}
