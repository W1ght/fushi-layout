//! 圆角裁剪和填充共用设备坐标的轮廓。
use super::{shape, Bounds, Canvas, Radii};
use skia_safe::{ClipOp, M44};
#[path = "skia_contour.rs"]
mod skia_contour;
use skia_contour::contour;

pub(in crate::skia_painter) fn clip(canvas: &Canvas, r: Bounds, radii: Radii, op: ClipOp) {
    clip_contour(canvas, r, radii, op, true);
}
pub(in crate::skia_painter) fn clip_contour(
    canvas: &Canvas,
    r: Bounds,
    radii: Radii,
    op: ClipOp,
    keep_conics: bool,
) {
    if let Some(path) = contour(canvas, r, radii, keep_conics) {
        let matrix = canvas.local_to_device_as_3x3();
        canvas.reset_matrix();
        canvas.clip_path(&path, op, true);
        canvas.set_matrix(&M44::from(matrix));
    } else {
        canvas.clip_rrect(shape(r, radii, 1.), op, true);
    }
}

// 填充直接扫描曲线，保留两侧切点的旧版投影。
pub(in crate::skia_painter) fn fill(canvas: &Canvas, r: Bounds, radii: Radii, color: [u8; 4]) {
    if r.width <= 0. || r.height <= 0. || color[3] == 0 {
        return;
    }
    let mut paint = super::ink(color);
    paint.set_anti_alias(true);
    if let Some(path) = contour(canvas, r, radii, false) {
        let matrix = canvas.local_to_device_as_3x3();
        canvas.reset_matrix();
        canvas.draw_path(&path, &paint);
        canvas.set_matrix(&M44::from(matrix));
    } else {
        canvas.draw_rrect(shape(r, radii, 1.), &paint);
    }
}
