//! Blink 的盒几何像素对齐：`PhysicalRect`（`LayoutUnit`）先 `ToPixelSnappedRect`，
//! 半径按 `ContouredBorderGeometry::PixelSnappedContouredBorder` 在吸附后的矩形上
//! `ConstrainRadii`，边宽按 `StyleBuilderConverter::ConvertBorderWidth` 取整，之后才交给
//! `GraphicsContext`。
//!
//! 参考端的设备像素比来自设备模拟（`Emulation.setDeviceMetricsOverride`）：Blink 在 zoom 1 的
//! CSS px 里排版与吸附，设备像素比只是光栅化时的 CTM 缩放（Chrome 158 实测：DPR 1.5 下 1px 边框
//! 占 1.5 设备像素，1.5px 边框取整为 1 CSS px）。所以绘制端以比例 1 调用 [`device_box`]
//! （`paint_hints::snapped_geometry`），几何留在 CSS px，DPR 并进 CTM。
//!
//! 对照源码（Chromium `refs/branch-heads/8127`）：
//! - `third_party/blink/renderer/platform/geometry/layout_unit.h`：`FixedPoint`（6 位小数，
//!   `Round`、`Fraction`、`ToInt`）、`SnapSizeToPixel`；
//! - `third_party/blink/renderer/core/layout/geometry/physical_rect.h`：`PixelSnappedOffset`
//!   （`ToRoundedPoint`）、`PixelSnappedWidth` / `Height`、`ToPixelSnappedRect`；
//! - `third_party/blink/renderer/core/paint/contoured_border_geometry.cc`：
//!   `PixelSnappedContouredBorder`（半径按未吸附尺寸求出后，在吸附矩形上 `ConstrainRadii`）；
//! - `third_party/blink/renderer/platform/geometry/float_rounded_rect.cc`：`ConstrainRadii`、
//!   `Radii::Scale`（任一维为 0 时整角清零）；
//! - `third_party/blink/renderer/core/css/resolver/style_builder_converter.cc`：
//!   `ClampLineWidth`（(0, 1) 取 1，其余向下取整）。
//!
//! 显示列表的盒坐标是 CSS px。未变换的盒由 frame 对齐到 CSS 整数网格，乘上 DPR 即 Blink 的
//! 设备 `LayoutUnit`；变换后的盒坐标是映射后的值，Blink 在变换前的局部坐标里吸附，绘制端
//! 无从还原。frame 端给经过变换映射的盒与裁剪标上 fl-display/2 的 `transformed`
//! （`paint_hints::device_geometry` 据此不吸附），未标注的盒仍只在四边都落在 CSS 整数网格上时吸附。

type Bounds = [f64; 4];
type Radii = [[f64; 2]; 4];

/// `kFixedPointDenominator`（`LayoutUnit` 的 6 位小数）。
const DENOMINATOR: i32 = 64;

/// `gfx::SizeF` 的钳制：不大于 `8·ε` 记 0。
fn clamp_size(v: f32) -> f32 {
    if v > 8. * f32::EPSILON {
        v
    } else {
        0.
    }
}

/// 设备像素值 → `LayoutUnit` 原始值。frame 给的是 CSS px（Blink 设备 `LayoutUnit` 除以 DPR），
/// 乘回 DPR 后按 1/64 取最近值，消除除法与乘法带来的浮点误差（`FixedPoint::FromDoubleRound`）。
fn layout_unit(device: f64) -> i32 {
    let raw = (device * f64::from(DENOMINATOR)).round();
    if raw.is_nan() {
        0
    } else {
        raw.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    }
}

/// `FixedPoint::ToInt`：向零截断。
fn to_int(raw: i32) -> i32 {
    raw / DENOMINATOR
}

/// `FixedPoint::Fraction`：保留符号的余数。
fn fraction(raw: i32) -> i32 {
    raw % DENOMINATOR
}

/// `FixedPoint::Round`：`ToInt() + ((Fraction().RawValue() + 32) >> 6)`。
fn round(raw: i32) -> i32 {
    to_int(raw).wrapping_add(fraction(raw).wrapping_add(DENOMINATOR / 2) >> 6)
}

/// `SnapSizeToPixel(size, location)`。
fn snap_size_to_pixel(size: i32, location: i32) -> i32 {
    let frac = fraction(location);
    let result = round(frac.wrapping_add(size)).wrapping_sub(round(frac));
    if result == 0 && !(-4..=4).contains(&size) {
        return if size > 0 { 1 } else { -1 };
    }
    result
}

/// `ToPixelSnappedRect(PhysicalRect)`：返回设备像素 (x, y, 宽, 高)。
pub fn to_pixel_snapped_rect(device: Bounds) -> [i32; 4] {
    let [x, y, w, h] = device.map(layout_unit);
    [
        round(x),
        round(y),
        snap_size_to_pixel(w, x),
        snap_size_to_pixel(h, y),
    ]
}

/// `FloatRoundedRect::ConstrainRadii`：任一方向上相邻半径之和超过边长时按同一比例缩小。
/// 半径顺序为左上、右上、右下、左下，每角 (水平, 竖直)。
pub fn constrain_radii(width: f32, height: f32, radii: [[f32; 2]; 4]) -> [[f32; 2]; 4] {
    let [tl, tr, br, bl] = radii;
    let mut factor = 1.0_f32;
    let horizontal = (tl[0] + tr[0]).max(bl[0] + br[0]);
    if horizontal > width {
        factor = (width / horizontal).min(factor);
    }
    let vertical = (tl[1] + bl[1]).max(tr[1] + br[1]);
    if vertical > height {
        factor = (height / vertical).min(factor);
    }
    if factor == 1. {
        return radii;
    }
    // Radii::Scale：gfx::SizeF::Scale 逐维相乘并钳制，任一维为 0 时整角清零。
    radii.map(|[a, b]| {
        let (a, b) = (clamp_size(a * factor), clamp_size(b * factor));
        if a == 0. || b == 0. {
            [0., 0.]
        } else {
            [a, b]
        }
    })
}

/// `StyleBuilderConverter::ClampLineWidth(ComputeLength<float>)`：(0, 1) 取 1，其余向下取整。
pub fn device_border_width(css: f64, dpr: f64) -> i32 {
    let w = f64::from((css * dpr) as f32);
    if w > 0. && w < 1. {
        return 1;
    }
    if w.is_nan() || w <= 0. {
        return 0;
    }
    w.floor().min(f64::from(i32::MAX)) as i32
}

/// 盒的四边是否都在 CSS 整数网格上（frame 对未变换的盒做过 CSS 像素对齐）。
fn on_css_grid([x, y, w, h]: Bounds) -> bool {
    let int = |v: f64| v.is_finite() && v == v.round();
    int(x) && int(y) && int(x + w) && int(y + h)
}

/// 换算到设备像素后的盒：吸附矩形、约束后的半径与整数边宽（都以 f64 表示，CTM 为单位阵）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceBox {
    pub bounds: Bounds,
    pub radii: Radii,
    pub widths: Option<[f64; 4]>,
}

/// 按 Blink 约定把一条盒命令换算到设备像素；盒不在 CSS 整数网格上（已变换）时返回 `None`，
/// 调用方沿用 CSS px 几何与 DPR 缩放的 CTM。
pub fn device_box(
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
) -> Option<DeviceBox> {
    if !on_css_grid(bounds) || dpr.is_nan() || dpr <= 0. {
        return None;
    }
    let [x, y, w, h] = to_pixel_snapped_rect(bounds.map(|v| v * dpr));
    // 半径按未吸附的尺寸求出（CSS 半径 × zoom，float），再在吸附矩形上约束。
    let device_radii =
        radii.map(|[a, b]| [clamp_size((a * dpr) as f32), clamp_size((b * dpr) as f32)]);
    let constrained = constrain_radii(w as f32, h as f32, device_radii);
    Some(DeviceBox {
        bounds: [f64::from(x), f64::from(y), f64::from(w), f64::from(h)],
        radii: constrained.map(|[a, b]| [f64::from(a), f64::from(b)]),
        widths: widths.map(|ws| ws.map(|v| f64::from(device_border_width(v, dpr)))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapped_rect_rounds_edges_at_fractional_dpr() {
        // CSS (1, 0, 7, 8) × 1.5 = (1.5, 0, 10.5, 12)：左缘 1.5 → 2，右缘 12 → 12，宽 10。
        assert_eq!(to_pixel_snapped_rect([1.5, 0., 10.5, 12.]), [2, 0, 10, 12]);
        // 左缘 0.25、宽 0.5：右缘 0.75 取整为 1，宽为 1。
        assert_eq!(to_pixel_snapped_rect([0.25, 0., 0.5, 1.]), [0, 0, 1, 1]);
        // 负坐标：−1.5 的 Round 为 −1（半数向上）。
        assert_eq!(to_pixel_snapped_rect([-1.5, 0., 3., 1.]), [-1, 0, 3, 1]);
        // 极窄但非零的宽：至少 1 像素。
        assert_eq!(snap_size_to_pixel(5, 0), 1);
    }

    #[test]
    fn border_width_floors_to_device_pixels() {
        assert_eq!(device_border_width(1., 1.5), 1);
        assert_eq!(device_border_width(3., 1.5), 4);
        assert_eq!(device_border_width(0.5, 1.), 1);
        assert_eq!(device_border_width(0., 2.), 0);
    }

    #[test]
    fn radii_shrink_together_when_the_snapped_rect_is_too_small() {
        let r = constrain_radii(10., 20., [[6., 6.], [6., 6.], [6., 6.], [6., 6.]]);
        assert_eq!(r, [[5., 5.]; 4]);
        // 竖直方向不足时清掉一维为 0 的角。
        let r = constrain_radii(10., 4., [[4., 8.], [0., 0.], [3., 0.], [2., 2.]]);
        assert!((r[0][1] - 8. * 0.4).abs() < 1e-6);
        assert_eq!(r[2], [0., 0.]);
    }

    #[test]
    fn transformed_boxes_keep_css_geometry() {
        assert!(device_box(1.5, [0.5, 0., 3., 3.], [[0.; 2]; 4], None).is_none());
        let d = device_box(1.5, [1., 0., 7., 8.], [[2.; 2]; 4], Some([1., 1., 1., 1.])).unwrap();
        assert_eq!(d.bounds, [2., 0., 10., 12.]);
        assert_eq!(d.radii, [[3.; 2]; 4]);
        assert_eq!(d.widths, Some([1.; 4]));
    }
}
