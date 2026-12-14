//! Windows 对照端直接在原生 Skia 画布上绘制纯色 SVG 路径。
//! 结构和几何由受限 usvg 解析器提供，绘制器不打开文件或解析外链。
use super::{ink, Bounds};
use fl_engine::images::VectorImage;
use resvg::usvg;
use skia_safe::{paint, Canvas, Matrix, Paint, PathBuilder, PathFillType, Rect};
use tiny_skia::PathSegment;

#[path = "skia_svg_color.rs"]
mod filter_color;
#[path = "skia_svg_gradient.rs"]
mod skia_gradient;
#[path = "skia_pattern.rs"]
mod skia_pattern;
pub(super) use skia_pattern::Cache as PatternCache;

/// 先检查整棵树，不支持的图片整体走原有渲染，不允许只画一部分。
fn supported(group: &usvg::Group) -> bool {
    supported_at(group, 0)
}

fn supported_at(group: &usvg::Group, depth: usize) -> bool {
    let isolated = group.should_isolate();
    (!isolated || (depth < 4 && filter_color::paint(group).is_some()))
        && group.children().iter().all(|node| match node {
            usvg::Node::Group(g) => supported_at(g, depth + usize::from(isolated)),
            usvg::Node::Path(p) => {
                p.fill()
                    .is_none_or(|f| matches!(f.paint(), usvg::Paint::Color(_)))
                    && p.stroke().is_none_or(|s| {
                        matches!(s.paint(), usvg::Paint::Color(_))
                            && s.linejoin() != usvg::LineJoin::MiterClip
                    })
            }
            _ => false,
        })
}

fn brush(color: &usvg::Paint, opacity: usvg::Opacity, antialias: bool) -> Paint {
    let usvg::Paint::Color(c) = color else {
        unreachable!("已校验为纯色路径")
    };
    let mut paint = ink([c.red, c.green, c.blue, (opacity.get() * 255.).round() as u8]);
    paint.set_anti_alias(antialias);
    paint
}

fn draw_path(canvas: &Canvas, path: &usvg::Path, img: &VectorImage) {
    let mut builder = PathBuilder::new();
    if let Some(&[rx, ry]) = img.rounded_rects.get(path.id()) {
        let b = path.bounding_box();
        let r = skia_safe::RRect::new_rect_xy(
            Rect::from_xywh(b.x(), b.y(), b.width(), b.height()),
            rx.min(b.width() * 0.5),
            ry.min(b.height() * 0.5),
        );
        builder.add_rrect(r, None, None);
    } else if img.ellipses.contains(path.id()) {
        let b = path.bounding_box();
        builder.add_oval(
            Rect::from_xywh(b.x(), b.y(), b.width(), b.height()),
            None,
            None,
        );
    } else {
        let xy = |p: tiny_skia::Point| (p.x, p.y);
        for segment in path.data().segments() {
            match segment {
                PathSegment::MoveTo(p) => builder.move_to(xy(p)),
                PathSegment::LineTo(p) => builder.line_to(xy(p)),
                PathSegment::QuadTo(a, b) => builder.quad_to(xy(a), xy(b)),
                PathSegment::CubicTo(a, b, c) => builder.cubic_to(xy(a), xy(b), xy(c)),
                PathSegment::Close => builder.close(),
            };
        }
    }
    if path
        .fill()
        .is_some_and(|f| f.rule() == usvg::FillRule::EvenOdd)
    {
        builder.set_fill_type(PathFillType::EvenOdd);
    }
    let geometry = builder.detach();
    let m = path.abs_transform();
    let save = canvas.save();
    canvas.concat(&Matrix::new_all(
        m.sx, m.kx, m.tx, m.ky, m.sy, m.ty, 0., 0., 1.,
    ));
    let aa = path.rendering_mode().use_shape_antialiasing();
    let fill = || {
        if let Some(f) = path.fill() {
            let paint = brush(f.paint(), f.opacity(), aa);
            if let Some((rect, true, _)) = geometry
                .is_rect()
                .filter(|_| img.rectangles.contains(path.id()))
            {
                canvas.draw_rect(rect, &paint);
            } else {
                canvas.draw_path(&geometry, &paint);
            }
        }
    };
    let stroke = || {
        if let Some(s) = path.stroke() {
            let mut paint = brush(s.paint(), s.opacity(), aa);
            paint
                .set_style(paint::Style::Stroke)
                .set_stroke_width(s.width().get())
                .set_stroke_miter(s.miterlimit().get())
                .set_stroke_cap(match s.linecap() {
                    usvg::LineCap::Butt => paint::Cap::Butt,
                    usvg::LineCap::Round => paint::Cap::Round,
                    usvg::LineCap::Square => paint::Cap::Square,
                })
                .set_stroke_join(match s.linejoin() {
                    usvg::LineJoin::Round => paint::Join::Round,
                    usvg::LineJoin::Bevel => paint::Join::Bevel,
                    _ => paint::Join::Miter,
                });
            // Blink `StrokeData::SetLineDash`：奇数个间隔重复一遍，交给 SkDashPathEffect；
            // usvg 已按 SVG 规则把负值与全零的数组归为实线并补成偶数个。
            if let Some(dashes) = s.dasharray() {
                if let Some(effect) = skia_safe::PathEffect::dash(dashes, s.dashoffset()) {
                    paint.set_path_effect(effect);
                }
            }
            canvas.draw_path(&geometry, &paint);
        }
    };
    if path.paint_order() == usvg::PaintOrder::FillAndStroke {
        fill();
        stroke();
    } else {
        stroke();
        fill();
    }
    canvas.restore_to_count(save);
}

fn draw_group(canvas: &Canvas, group: &usvg::Group, img: &VectorImage) {
    let layer = filter_color::paint(group).map(|paint| {
        let bounds = group.abs_stroke_bounding_box();
        let clip = Rect::from_xywh(bounds.x(), bounds.y(), bounds.width(), bounds.height());
        let rec = skia_safe::canvas::SaveLayerRec::default()
            .bounds(&clip)
            .paint(&paint);
        canvas.save_layer(&rec)
    });
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => draw_group(canvas, g, img),
            usvg::Node::Path(p) if p.is_visible() => draw_path(canvas, p, img),
            _ => {}
        }
    }
    if let Some(saved) = layer {
        canvas.restore_to_count(saved);
    }
}

pub(super) fn draw(
    canvas: &Canvas,
    img: &VectorImage,
    rect: Bounds,
    dpr: f64,
) -> Result<bool, String> {
    if skia_gradient::draw(canvas, img, rect, dpr)? {
        return Ok(true);
    }
    let tree = &img.tree;
    if !supported(tree.root()) {
        return Ok(false);
    }
    let x = (rect.x * dpr) as f32;
    let y = (rect.y * dpr) as f32;
    let w = (rect.width * dpr) as f32;
    let h = (rect.height * dpr) as f32;
    let limits = Rect::from_xywh(x, y, w, h);
    super::skia_controls::paint(canvas, limits, |canvas| {
        let save = canvas.save();
        // 视口边缘按设备像素裁剪，形状本身仍保留浮点坐标和抗锯齿。
        // 若整个描边盒都在视口内，不引入额外的裁剪掩码。
        let bounds = tree.root().abs_stroke_bounding_box();
        if bounds.left() < 0.
            || bounds.top() < 0.
            || bounds.right() > tree.size().width()
            || bounds.bottom() > tree.size().height()
        {
            canvas.clip_rect(Rect::from_xywh(x, y, w, h), None, false);
        }
        canvas.translate((x, y));
        canvas.scale((w / tree.size().width(), h / tree.size().height()));
        draw_group(canvas, tree.root(), img);
        canvas.restore_to_count(save);
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fl_engine::images::Image;

    fn parse(content: &str) -> Image {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">{content}</svg>"#
        );
        use base64::{engine::general_purpose::STANDARD, Engine};
        Image::from_data_url(&format!(
            "data:image/svg+xml;base64,{}",
            STANDARD.encode(svg)
        ))
        .unwrap()
    }

    #[test]
    fn rounded_rect_metadata_requires_an_unambiguous_source() {
        let shape = parse(r#"<rect width="20" height="12" rx="2.5"/>"#);
        let tree = shape.vector_tree([40, 24], [20., 12.]).unwrap().unwrap();
        assert_eq!(tree.rounded_rects.get(""), Some(&[2.5, 2.5]));
        let shape = parse(
            r#"<rect width="8" height="8" rx="2"/><rect x="9" width="8" height="8" rx="1"/>"#,
        );
        let tree = shape.vector_tree([20, 20], [20., 20.]).unwrap().unwrap();
        assert!(tree.rounded_rects.is_empty());
        let shape = parse(
            r#"<rect id="shape" width="8" height="8" rx="1px" ry="3"/><path d="M9 9L11 9L11 11Z"/>"#,
        );
        let tree = shape.vector_tree([20, 20], [20., 20.]).unwrap().unwrap();
        assert_eq!(tree.rounded_rects.get("shape"), Some(&[1., 3.]));
    }

    #[test]
    fn rejects_over_budget_and_preserves_complex_image_fallback() {
        let image = parse(r#"<path d="M1 1H20V20Z"/>"#);
        assert!(image.vector_tree([8192, 8192], [20., 20.]).is_err());
        let image = parse(r#"<path d="M1 1H20V20Z"/><g opacity=".4"><path d="M2 2H4V4Z"/></g>"#);
        let vector = image.vector_tree([20, 20], [20., 20.]).unwrap().unwrap();
        assert!(!supported(vector.tree.root()));
        assert!(image.rasterize(20, 20).is_ok());
    }

    #[test]
    fn no_resolver_for_file_or_nested_image_references() {
        let image = parse(
            r#"<image width="20" height="20" href="file:///unavailable.png"/>
            <image width="20" height="20" href="data:image/svg+xml;base64,PHN2Zy8+"/>
            <ellipse id="ring" cx="10" cy="10" rx="7" ry="3"/>"#,
        );
        let vector = image.vector_tree([20, 20], [20., 20.]).unwrap().unwrap();
        assert!(supported(vector.tree.root()));
        assert!(vector.ellipses.contains("ring"));
        assert_eq!(vector.tree.root().children().len(), 1);
    }
}
