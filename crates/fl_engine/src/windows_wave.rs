//! Chromium 158 的波浪线先把一个完整周期录成黑色蒙版，沿行内方向
//! 重复后才着色。几何与遮挡在 CSS 坐标中确定，栅格化延后至生成原生帧。
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/paint/decoration_line_painter.cc
use crate::fragments::Rect as Bounds;
use skia_safe::{paint, path_utils, Color, Paint, PathBuilder, Rect};
pub(super) struct Tile {
    path: String,
    top: f32,
    size: Rect,
}

impl Tile {
    pub(super) fn record(thickness: f32) -> Option<Self> {
        if !(0.0..=128.).contains(&thickness) || thickness == 0. {
            return None;
        }
        let t = thickness.max(1.);
        let period = 2. * (2. * t).floor() + 3.;
        let amplitude = (3. * t).floor() + 1.5;
        // 周期两端各多绘一段，裁取中段，避免接缝处出现端帽。
        let mut path = PathBuilder::new();
        path.move_to((-period, 0.5));
        for start in [-period, 0., period] {
            let mid = start + period * 0.5;
            path.cubic_to(
                (mid, 0.5 + amplitude),
                (mid, 0.5 - amplitude),
                (start + period, 0.5),
            );
        }
        let curve = path.detach();
        let mut brush = Paint::default();
        brush
            .set_anti_alias(true)
            .set_color(Color::BLACK)
            .set_style(paint::Style::Stroke)
            .set_stroke_width(thickness);
        let mut outline = PathBuilder::new();
        if !path_utils::fill_path_with_paint(&curve, &brush, &mut outline, None, None) {
            return None;
        }
        let bounds = outline.detach().compute_tight_bounds();
        let top = bounds.top.floor();
        let height = bounds.bottom.ceil() - top;
        let size = Rect::from_wh(period, height);
        // 将同一段曲线变换到图案的局部坐标，目标端只需录制一次透明度蒙版。
        use std::fmt::Write;
        let y = 0.5 - top;
        let mut path = format!("M{} {y}", -period);
        for x in [-period, 0., period] {
            let m = x + period / 2.;
            write!(
                path,
                "C{m} {} {m} {} {} {y}",
                y + amplitude,
                y - amplitude,
                x + period
            )
            .ok()?;
        }
        Some(Self { path, top, size })
    }

    pub(super) fn band(&self, y: f64) -> (f64, f64) {
        let top = y + f64::from(self.top);
        (top, top + f64::from(self.size.height()))
    }

    /// 用标准 SVG 图案保留单色瓦片与目标色，前端可以独立复现。
    pub(super) fn pattern(&self, line: super::Stroke, visible: [f64; 2]) -> (String, Bounds) {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let period = self.size.width();
        let height = self.size.height();
        let path = &self.path;
        let x = line.left - visible[0];
        let segment = visible[1] - visible[0];
        let width = line.right - line.left;
        let thickness = line.width;
        let [r, g, b, a] = line.color;
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{segment}" height="{height}"><defs><pattern id="ink" patternUnits="userSpaceOnUse" x="{x}" width="{period}" height="{height}"><path fill="none" stroke="#{r:02x}{g:02x}{b:02x}" stroke-width="{thickness}" stroke-opacity="{}" d="{path}"/></pattern></defs><rect x="{x}" width="{width}" height="{height}" fill="url(#ink)"/></svg>"##,
            f64::from(a) / 255.
        );
        let mut uri = String::from("data:image/svg+xml;base64,");
        STANDARD.encode_string(svg.as_bytes(), &mut uri);
        let bounds = Bounds {
            x: visible[0],
            y: line.y + f64::from(self.top),
            width: segment,
            height: f64::from(height),
        };
        (uri, bounds)
    }
}
