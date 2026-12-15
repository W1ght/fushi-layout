//! 内置 tiny-skia 的抗锯齿路径填充（resvg 绘制 SVG 的路径、遮罩与裁剪都经它）与引擎自己的
//! Skia AAA 扫描器（`fl_aaa`）求出同一份覆盖率（`third_party/tiny-skia/PATCHES.md` P3）。

use tiny_skia::{FillRule, Mask, MaskType, PathBuilder, Pixmap, Transform};

/// 曲线、斜边、小数坐标与越界部分都有的路径：覆盖 AAA 的掩码 / 游程两种 blitter 与裁剪分支。
fn paths() -> Vec<tiny_skia::Path> {
    let mut v = Vec::new();
    v.push(PathBuilder::from_circle(10.3, 9.7, 7.45).unwrap());
    let mut pb = PathBuilder::new();
    pb.move_to(1.25, 0.5);
    pb.line_to(60.6, 3.3);
    pb.quad_to(30., 40., 2.75, 18.4);
    pb.close();
    v.push(pb.finish().unwrap());
    let mut pb = PathBuilder::new();
    pb.move_to(-5., 4.5);
    pb.cubic_to(20., -10., 50., 50., 70.2, 12.5);
    pb.line_to(30.5, 30.5);
    pb.close();
    v.push(pb.finish().unwrap());
    v
}

#[test]
fn tiny_skia_mask_fill_uses_aaa_coverage() {
    let (w, h) = (64, 32);
    for path in paths() {
        for ts in [
            Transform::identity(),
            Transform::from_row(0.8, 0.3, -0.2, 0.9, 3.5, 1.25),
        ] {
            let mut mask = Mask::new(w, h).unwrap();
            mask.fill_path(&path, FillRule::Winding, true, ts);
            let want = fl_aaa::fill_path(&path, ts, w, h);
            assert_eq!(mask.data(), &want[..], "变换 {ts:?}");
        }
    }
}

#[test]
fn tiny_skia_opaque_fill_alpha_is_aaa_coverage() {
    let (w, h) = (64, 32);
    for path in paths() {
        let mut pixmap = Pixmap::new(w, h).unwrap();
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(0, 0, 0, 255);
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        let alpha: Vec<u8> = pixmap.data().chunks(4).map(|p| p[3]).collect();
        let want = fl_aaa::fill_path(&path, Transform::identity(), w, h);
        assert_eq!(alpha, want);
        // 同一路径经遮罩转成 alpha 掩码，与直接求覆盖率一致。
        let from_pixmap = Mask::from_pixmap(pixmap.as_ref(), MaskType::Alpha);
        assert_eq!(from_pixmap.data(), &want[..]);
    }
}

/// 纯色 SrcOver 的填充与描边按 Skia 选传统 N32 blitter：与 fl_aaa 的 `drawPath` 逐字节相同
/// （`third_party/tiny-skia/PATCHES.md` P4）。
#[test]
fn tiny_skia_solid_paint_matches_skia_legacy_blitter() {
    let (w, h) = (64, 32);
    let color = [40_u8, 120, 200, 170];
    let ts = Transform::from_row(0.9, 0.2, -0.1, 1.1, 2.5, 0.75);
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    for path in paths() {
        let backdrop = |p: &mut Pixmap| p.fill(tiny_skia::Color::from_rgba8(250, 240, 230, 255));
        let mut got = Pixmap::new(w, h).unwrap();
        backdrop(&mut got);
        got.fill_path(&path, &paint, FillRule::EvenOdd, ts, None);
        let mut want = Pixmap::new(w, h).unwrap();
        backdrop(&mut want);
        let fill = fl_aaa::FillType {
            even_odd: true,
            inverse: false,
        };
        fl_aaa::fill_path_rgba(
            want.data_mut(),
            w,
            h,
            &fl_aaa::Path::from_tiny(&path),
            fill,
            ts,
            color,
        )
        .unwrap();
        assert_eq!(got.data(), want.data());

        let mut stroke = tiny_skia::Stroke {
            width: 3.5,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Bevel,
            ..Default::default()
        };
        stroke.dash = tiny_skia::StrokeDash::new(vec![7., 3.], 2.);
        let mut got = Pixmap::new(w, h).unwrap();
        got.stroke_path(&path, &paint, &stroke, ts, None);
        let mut style = fl_aaa::stroke::StrokeStyle::new(3.5);
        style.cap = fl_aaa::stroke::Cap::Round;
        style.join = fl_aaa::stroke::Join::Bevel;
        let sk = fl_aaa::draw::Paint {
            color,
            stroke: Some(style),
            path_effect: fl_aaa::dash::Dash::new(&[7., 3.], 2.),
        };
        let mut want = Pixmap::new(w, h).unwrap();
        fl_aaa::draw::draw_path(
            want.data_mut(),
            &fl_aaa::draw::RasterClip::device(w, h),
            &fl_aaa::Path::from_tiny(&path),
            fl_aaa::FillType::WINDING,
            &sk,
            ts,
        )
        .unwrap();
        assert_eq!(got.data(), want.data());
    }
}
