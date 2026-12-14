//! 仅供对照使用的 CPU 绘制端。使用布局时持有的字体实例，不查询系统字体或再次整形。
use crate::{
    aaa, glyph_mask, layers,
    transform_raster::{self, Mode, Space},
};
use fl_engine::{
    fonts::FontRegistry,
    fragments::Rect as Bounds,
    frame::{
        drop_shadow,
        effect::{self, Edge},
        Affine, BlendMode, Clip, Command, DropShadow, FillRule, FilterOp, Frame, Linear, PathVerb,
        SCHEMA,
    },
    images::Image,
    transform3d::projective_mul,
};
use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};
use tiny_skia::{Color, FilterQuality, Paint, Pattern, Pixmap, Rect, SpreadMode, Transform};

/// 字形轮廓直接构造成 AAA 光栅器的路径（`SkPathBuilder` 语义）。
#[derive(Default)]
struct Outline(aaa::Path);
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y)
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y)
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y)
    }
    fn close(&mut self) {
        self.0.close()
    }
}

/// `glyph_stroke` 的字形轮廓：描边走 tiny-skia 的描边器，路径用它自己的构造器。
#[derive(Default)]
struct StrokeOutline(tiny_skia::PathBuilder);
impl OutlineBuilder for StrokeOutline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y)
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y)
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y)
    }
    fn close(&mut self) {
        self.0.close()
    }
}

/// 纯色矩形：`SkCanvas::drawRect` → `skcpu::Draw::drawRect` → `SkScan::AntiFillRect`。
/// 变换分组里矩阵不保持矩形时改按路径填充（见 [`layers::fill_rect_xf`]）。
fn rect(surface: &mut Pixmap, dpr: f64, [x, y, w, h]: [f64; 4], color: [u8; 4], xf: Transform) {
    let px = |v: f64| (v * dpr) as f32;
    let device = [px(x), px(y), px(x + w), px(y + h)];
    if xf.is_identity() {
        aaa::fill_rect(surface, device, color);
    } else {
        layers::fill_rect_xf(surface, device, color, xf);
    }
}

/// 线性部分两列长度的较大者。只用平方根，保持逐字节一致。
fn column_scale(xf: Transform) -> f64 {
    let (a, b, c, d) = (
        f64::from(xf.sx),
        f64::from(xf.ky),
        f64::from(xf.kx),
        f64::from(xf.sy),
    );
    (a * a + b * b).sqrt().max((c * c + d * d).sqrt())
}

/// 变换分组里的图片：Blink `GraphicsContext::DrawImage` 在带矩阵的画布上 `drawImageRect`，
/// 填充抗锯齿开启。采样由局部（变换前）尺寸决定（`ComputeInterpolationQuality`）：
/// 原尺寸绘制得到 `kInterpolationNone`，随后被提升为 `kInterpolationLow`，即双线性。
/// 缩放的图片先按设备上的缩放栅格化到局部尺寸，再双线性映射，与无变换时的缩放路径一致。
fn transformed_image(
    surface: &mut Pixmap,
    dpr: f64,
    r: &Bounds,
    image: &Image,
    xf: Transform,
) -> Result<(), String> {
    let (w, h) = (r.width * dpr, r.height * dpr);
    if w.is_nan() || h.is_nan() || w <= 0. || h <= 0. {
        return Ok(());
    }
    let scale = column_scale(xf).max(f64::EPSILON);
    // CSS 尺寸恰为 PNG 固有尺寸时直接采样原图（Blink 判定用 float epsilon）。
    let integral = |v: f64| (v - v.round()).abs() < f64::from(f32::EPSILON);
    let natural = (integral(r.width) && integral(r.height))
        .then(|| image.native_png(r.width.round() as u32, r.height.round() as u32))
        .flatten();
    let owned;
    let bitmap = match natural {
        Some(bitmap) => bitmap,
        None => {
            let iw = ((w * scale).round() as u32).max(1);
            let ih = ((h * scale).round() as u32).max(1);
            owned = match image.native_png(iw, ih) {
                Some(bitmap) => bitmap.clone(),
                None => image.rasterize(iw, ih)?,
            };
            &owned
        }
    };
    let (x, y) = ((r.x * dpr) as f32, (r.y * dpr) as f32);
    let pattern = Transform::from_row(
        (w / f64::from(bitmap.width())) as f32,
        0.,
        0.,
        (h / f64::from(bitmap.height())) as f32,
        x,
        y,
    );
    let brush = Paint {
        shader: Pattern::new(
            bitmap.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.,
            pattern,
        ),
        anti_alias: true,
        ..Default::default()
    };
    if let Some(dest) = Rect::from_xywh(x, y, w as f32, h as f32) {
        surface.fill_rect(dest, &brush, xf, None);
    }
    Ok(())
}

/// 裁剪自带的仿射（子框架内容盒，CSS px）并进设备矩阵：轮廓按 DPR 放大后构造，
/// 所以仿射的平移部分乘 DPR，线性部分不变。
fn with_clip_affine(device: Transform, affine: Option<Affine>, dpr: f64) -> Transform {
    match affine {
        None => device,
        Some([a, b, c, d, e, f]) => device.pre_concat(Transform::from_row(
            a as f32,
            b as f32,
            c as f32,
            d as f32,
            (e * dpr) as f32,
            (f * dpr) as f32,
        )),
    }
}

fn bounds(r: &Bounds) -> [f64; 4] {
    [r.x, r.y, r.width, r.height]
}

/// 仅跳过完全透明的图元，不跨越变换、裁剪或分组边界。
pub(crate) fn next_cover(
    commands: &[Command],
    rect: &Bounds,
) -> Option<(usize, Option<[f64; 4]>, [u8; 4])> {
    let (index, cmd) = commands.iter().enumerate().find(|(_, cmd)| {
        !matches!(
            cmd,
            Command::GlyphRun {
                color: [_, _, _, 0],
                ..
            } | Command::Box {
                color: [_, _, _, 0],
                ..
            }
        )
    })?;
    let Command::Box {
        rect: cover,
        widths,
        color,
        radii,
    } = cmd
    else {
        return None;
    };
    (rect == cover && color[3] == 255 && *radii == [[0.; 2]; 4]).then_some((index, *widths, *color))
}

/// 同尺寸 PNG 无需插值；按预乘 RGBA8 做 source-over，保留低透明度阴影的整数覆盖率。
fn image_at(surface: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    let sx = x.saturating_neg().max(0) as usize;
    let sy = y.saturating_neg().max(0) as usize;
    let dx = x.max(0) as usize;
    let dy = y.max(0) as usize;
    let sw = src.width() as usize;
    let dw = surface.width() as usize;
    let width = sw.saturating_sub(sx).min(dw.saturating_sub(dx));
    let height = (src.height() as usize)
        .saturating_sub(sy)
        .min((surface.height() as usize).saturating_sub(dy));
    if width == 0 || height == 0 {
        return;
    }
    let data = surface.data_mut();
    for row in 0..height {
        let i = ((sy + row) * sw + sx) * 4;
        let j = ((dy + row) * dw + dx) * 4;
        let source = &src.data()[i..i + 4 * width];
        let target = &mut data[j..j + 4 * width];
        for (s, d) in source.chunks_exact(4).zip(target.chunks_exact_mut(4)) {
            match s[3] {
                0 => {}
                255 => d.copy_from_slice(s),
                alpha => {
                    let inverse = 256 - u16::from(alpha);
                    for c in 0..4 {
                        d[c] = s[c] + ((u16::from(d[c]) * inverse) >> 8) as u8;
                    }
                }
            }
        }
    }
}

/// 栈上的一层：设备空间图层（`push` 系列），或矢量绘制的 `push_transform` 进入前的空间。
enum Entry<'a> {
    Layer(Pixmap, Layer<'a>),
    Transform(Space),
}

/// 图层出栈时的合成方式。
enum Layer<'a> {
    /// 整体透明度与可选的圆角矩形裁剪。
    Group(f64, Option<&'a Clip>),
    /// 路径蒙版裁剪（fl-display/2 `push_path`），第三项为是否抗锯齿。
    Path(FillRule, &'a [PathVerb], bool),
    /// 圆角矩形之外的裁剪（fl-display/2 `push_outside`）。
    Outside(&'a Clip),
    /// 文字投影（fl-display/2 `push_shadow`），偏移与模糊已按进入时的绘制空间映射。
    Shadow(Vec<DropShadow>),
    /// 滤镜、透明度与混合模式（fl-display/2 `push_effect`），滤镜已按进入时的绘制空间映射。
    Effect(f64, BlendMode, Vec<FilterOp>),
}

/// tiny-skia 是 Skia 光栅流水线的移植，混合公式与 SkBlendMode 一一对应。
fn blend_mode(mode: BlendMode) -> tiny_skia::BlendMode {
    use tiny_skia::BlendMode as B;
    match mode {
        BlendMode::Normal => B::SourceOver,
        BlendMode::Multiply => B::Multiply,
        BlendMode::Screen => B::Screen,
        BlendMode::Overlay => B::Overlay,
        BlendMode::Darken => B::Darken,
        BlendMode::Lighten => B::Lighten,
        BlendMode::ColorDodge => B::ColorDodge,
        BlendMode::ColorBurn => B::ColorBurn,
        BlendMode::HardLight => B::HardLight,
        BlendMode::SoftLight => B::SoftLight,
        BlendMode::Difference => B::Difference,
        BlendMode::Exclusion => B::Exclusion,
        BlendMode::Hue => B::Hue,
        BlendMode::Saturation => B::Saturation,
        BlendMode::Color => B::Color,
        BlendMode::Luminosity => B::Luminosity,
        // Compositing 2 的 plus-lighter 即 Skia kPlus（逐分量相加并钳制）。
        BlendMode::PlusLighter => B::Plus,
    }
}

/// 局部坐标里的裁剪（可带自身仿射）在当前绘制空间下的合成参数：
/// `(圆角矩形, 裁剪仿射, 设备矩阵)`，交给 [`layers::composite`]。
/// 轴对齐空间直接改写矩形或把空间并进仿射，保持无变换时的精确路径。
type ClipGeometry = (([f64; 4], [[f64; 2]; 4]), Option<Affine>, Transform);

fn clip_in_space(c: &Clip, mode: Mode) -> ClipGeometry {
    match mode {
        Mode::Identity => (
            (bounds(&c.rect), c.radii),
            c.transform,
            Transform::identity(),
        ),
        Mode::AxisAligned([sx, sy, tx, ty]) => match c.transform {
            None => {
                let [x, y, w, h] = bounds(&c.rect);
                (
                    (
                        [x * sx + tx, y * sy + ty, w * sx, h * sy],
                        c.radii.map(|[u, v]| [u * sx, v * sy]),
                    ),
                    None,
                    Transform::identity(),
                )
            }
            Some([a, b, cc, d, e, f]) => (
                (bounds(&c.rect), c.radii),
                Some([sx * a, sy * b, sx * cc, sy * d, sx * e + tx, sy * f + ty]),
                Transform::identity(),
            ),
        },
        Mode::General(xf) => ((bounds(&c.rect), c.radii), c.transform, xf),
    }
}

/// `push_effect` 入栈：新图层底部先画经背景滤镜处理、按边框盒圆角裁剪的父层像素。
/// 裁剪在局部坐标里，按当前绘制空间映射；滤镜作用范围取映射后的设备外包矩形。
fn backdrop_layer(
    parent: &Pixmap,
    mut layer: Pixmap,
    target: &transform_raster::Target<'_>,
    space: &Space,
    backdrop: &[FilterOp],
    clip: Option<&Clip>,
) -> Pixmap {
    let Some(clip) = clip.filter(|_| !backdrop.is_empty()) else {
        return layer;
    };
    let dpr = target.dpr;
    let (w, h) = (parent.width() as usize, parent.height() as usize);
    let region = effect::device_region(&space.map_bounds(&clip.rect, clip.transform), dpr, w, h);
    let mut pixels = parent.data().to_vec();
    effect::apply(
        &mut pixels,
        w,
        h,
        dpr,
        &space.map_filters(backdrop),
        target.images,
        region,
        Edge::Mirror,
    );
    let Some(size) = tiny_skia::IntSize::from_wh(w as u32, h as u32) else {
        return layer;
    };
    if let Some(filtered) = Pixmap::from_vec(pixels, size) {
        let (rect, affine, xf) = clip_in_space(clip, space.mode(dpr));
        layers::composite(&mut layer, &filtered, dpr, 1., Some(rect), affine, xf);
    }
    layer
}

/// `push_effect` 出栈：整层运行滤镜链，乘透明度后按混合模式合成到父层。
fn composite_effect(
    parent: &mut Pixmap,
    child: Pixmap,
    target: &transform_raster::Target<'_>,
    opacity: f64,
    blend: BlendMode,
    filter: &[FilterOp],
) {
    let (w, h) = (child.width() as usize, child.height() as usize);
    let Some(size) = tiny_skia::IntSize::from_wh(child.width(), child.height()) else {
        return;
    };
    let child = if filter.is_empty() {
        child
    } else {
        let mut pixels = child.take();
        effect::apply(
            &mut pixels,
            w,
            h,
            target.dpr,
            filter,
            target.images,
            [0, 0, w, h],
            Edge::Decal,
        );
        match Pixmap::from_vec(pixels, size) {
            Some(p) => p,
            None => return,
        }
    };
    if blend == BlendMode::Normal {
        layers::composite(
            parent,
            &child,
            target.dpr,
            opacity,
            None,
            None,
            Transform::identity(),
        );
    } else if opacity.is_finite() && opacity > 0. {
        let paint = tiny_skia::PixmapPaint {
            opacity: opacity.clamp(0., 1.) as f32,
            blend_mode: blend_mode(blend),
            quality: tiny_skia::FilterQuality::Nearest,
        };
        parent.draw_pixmap(0, 0, child.as_ref(), &paint, Transform::identity(), None);
    }
}

/// 投影合成交给两个绘制端共用的整数实现，结果按预乘 source-over 覆盖到父层。
fn composite_shadow(parent: &mut Pixmap, child: &Pixmap, dpr: f64, shadows: &[DropShadow]) {
    let (w, h) = (child.width() as usize, child.height() as usize);
    let Some(out) = drop_shadow::compose(child.data(), w, h, dpr, shadows) else {
        return;
    };
    let Some(size) = tiny_skia::IntSize::from_wh(out.width as u32, out.height as u32) else {
        return;
    };
    if let Some(image) = Pixmap::from_vec(out.pixels, size) {
        image_at(parent, &image, out.x as i32, out.y as i32);
    }
}

pub(crate) fn draw(frame: &Frame, fonts: &FontRegistry) -> Result<Pixmap, String> {
    if frame.schema != SCHEMA {
        return Err("未知绘制协议".into());
    }
    let faces = frame
        .fonts
        .iter()
        .map(|key| {
            fonts
                .get(&key.family)
                .filter(|font| key.verify(font))
                .ok_or_else(|| format!("字体摘要或索引不符 {}", key.family))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let target = transform_raster::Target {
        images: &frame.images,
        faces: &faces,
        keys: &frame.fonts,
        viewport: frame.viewport,
        dpr: frame.dpr,
    };
    render(&frame.commands, &target, Some(Color::WHITE))
}

/// 在一张画布上执行一段命令。顶层帧用白底；合成层分组在透明画布上按局部坐标绘制。
pub(crate) fn render(
    commands: &[Command],
    target: &transform_raster::Target<'_>,
    background: Option<Color>,
) -> Result<Pixmap, String> {
    let dpr = target.dpr;
    let w = (target.viewport[0] * dpr).round() as u32;
    let h = (target.viewport[1] * dpr).round() as u32;
    let pixels = u64::from(w) * u64::from(h);
    if w == 0 || h == 0 || pixels > 64 * 1024 * 1024 {
        return Err(format!("不可分配的画布尺寸 {w}×{h}"));
    }
    let blank = || Pixmap::new(w, h).ok_or("创建画布失败");
    let mut surface = blank()?;
    if let Some(color) = background {
        surface.fill(color);
    }
    let mut stack: Vec<Entry> = Vec::new();
    let mut space = Space::IDENTITY;
    // Skia 只在不透明、未进入透明图层的画布上出 LCD 文字；合成层的透明画布不算。
    let opaque_canvas = background.is_some_and(|c| c.is_opaque());
    let faces = target.faces;
    let mut consumed = None;
    let mut skip_to = 0;
    let mut text = glyph_mask::Cache::new(glyph_mask::Platform::Linux);
    for (index, raw) in commands.iter().enumerate() {
        if consumed == Some(index) || index < skip_to {
            continue;
        }
        // 轴对齐的正缩放与平移直接改写命令坐标；旋转、斜切把矩阵交给光栅器。
        let mode = space.mode(dpr);
        let mapped;
        let (item, xf) = match mode {
            Mode::Identity => (raw, Transform::identity()),
            Mode::AxisAligned(axis) => {
                mapped = transform_raster::map_axis(raw, axis);
                (&mapped, Transform::identity())
            }
            Mode::General(xf) => (raw, xf),
        };
        match item {
            Command::PushTransform { .. } => {
                // 矩阵取未改写的原始命令，它作用在当前空间的局部坐标上。
                let Command::PushTransform { matrix, layer } = raw else {
                    unreachable!("映射保持命令种类");
                };
                // 没有合成层的仿射分组：矩阵并入当前空间，组内命令按变换后的几何直接绘制。
                if transform_raster::draws_in_place(matrix, *layer) {
                    if let Some(next) = space.then(matrix) {
                        if !next.invertible() {
                            skip_to = transform_raster::group_end(commands, index)? + 1;
                            continue;
                        }
                        stack.push(Entry::Transform(space));
                        space = next;
                        continue;
                    }
                }
                // 合成层或射影矩阵：局部栅格化后按屏幕矩阵采样合成。
                // 当前空间乘分组矩阵得到局部 CSS px 到设备像素的映射。
                let end = transform_raster::group_end(commands, index)?;
                let device = projective_mul(
                    &[dpr, 0., 0., 0., dpr, 0., 0., 0., 1.],
                    &projective_mul(&space.0, matrix),
                );
                transform_raster::composite_group(
                    &mut surface,
                    &commands[index + 1..end],
                    &device,
                    dpr,
                    &mut |local, viewport, scale| {
                        render(
                            local,
                            &transform_raster::Target {
                                images: target.images,
                                faces,
                                keys: target.keys,
                                viewport,
                                dpr: scale,
                            },
                            None,
                        )
                    },
                )?;
                skip_to = end + 1;
            }
            // 图层种类记录原始命令：`pop` 时绘制空间已回到同一层，在那里统一映射。
            Command::Push { .. } => {
                let Command::Push { opacity, clip } = raw else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Group(*opacity, clip.as_ref()),
                ));
            }
            Command::PushShadow { .. } => {
                let Command::PushShadow { shadows } = raw else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Shadow(space.map_shadows(shadows)),
                ));
            }
            Command::PushEffect { .. } => {
                let Command::PushEffect {
                    opacity,
                    blend,
                    filter,
                    backdrop,
                    clip,
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 3) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                let layer =
                    backdrop_layer(&surface, blank()?, target, &space, backdrop, clip.as_ref());
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, layer),
                    Layer::Effect(*opacity, *blend, space.map_filters(filter)),
                ));
            }
            Command::PushPath { .. } => {
                let Command::PushPath {
                    fill_rule,
                    path,
                    antialias,
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Path(*fill_rule, path, *antialias),
                ));
            }
            Command::PushOutside { .. } => {
                let Command::PushOutside { clip } = raw else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Outside(clip),
                ));
            }
            // 线宽与虚线段长是标量，非等比缩放下不能改写坐标，所以描边总在原始命令上带矩阵绘制。
            Command::Stroke { .. } => {
                let Command::Stroke {
                    rect: r,
                    radii,
                    width,
                    color,
                    dash,
                    round_cap,
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                layers::stroke_round_rect(
                    &mut surface,
                    dpr,
                    bounds(r),
                    *radii,
                    *width,
                    *color,
                    *dash,
                    *round_cap,
                    space.device(dpr),
                )
            }
            Command::Pop => match stack.pop().ok_or("图层栈下溢")? {
                Entry::Transform(previous) => space = previous,
                Entry::Layer(mut parent, layer) => {
                    let device = space.device(dpr);
                    match layer {
                        Layer::Group(opacity, clip) => {
                            // 裁剪在 `push` 时的局部坐标里；`pop` 时空间已回到同一层。
                            let (clip, affine, clip_xf) = match clip {
                                None => (None, None, Transform::identity()),
                                Some(c) => {
                                    let (rect, affine, xf) = clip_in_space(c, space.mode(dpr));
                                    (Some(rect), affine, xf)
                                }
                            };
                            layers::composite(
                                &mut parent,
                                &surface,
                                dpr,
                                opacity,
                                clip,
                                affine,
                                clip_xf,
                            )
                        }
                        Layer::Path(rule, path, antialias) => layers::composite_path(
                            &mut parent,
                            &surface,
                            dpr,
                            rule,
                            path,
                            antialias,
                            device,
                        ),
                        Layer::Outside(clip) => layers::composite_outside(
                            &mut parent,
                            &surface,
                            dpr,
                            bounds(&clip.rect),
                            clip.radii,
                            with_clip_affine(device, clip.transform, dpr),
                        ),
                        Layer::Shadow(shadows) => {
                            composite_shadow(&mut parent, &surface, dpr, &shadows)
                        }
                        Layer::Effect(opacity, blend, filter) => {
                            let child = std::mem::replace(&mut surface, blank()?);
                            composite_effect(&mut parent, child, target, opacity, blend, &filter);
                        }
                    }
                    surface = parent;
                }
            },
            Command::Box {
                rect: r,
                radii,
                widths,
                color,
            } => {
                if color[3] == 0 {
                    continue;
                }
                if widths.is_none() && *radii == [[0.; 2]; 4] {
                    // 相邻不透明矩形完全覆盖时，底色不应从半像素边缘透出。
                    // 同盒的底色和不透明边框只算一次像素面积，防止外沿二次混色。
                    // 映射不改变「同一矩形」的判定，所以在原始命令上查找。
                    let Command::Box { rect: raw_rect, .. } = raw else {
                        unreachable!("映射保持命令种类");
                    };
                    if let Some((next, stroke, ink)) = next_cover(&commands[index + 1..], raw_rect)
                    {
                        if stroke.is_none() {
                            continue;
                        }
                        let stroke = match mode {
                            Mode::AxisAligned([sx, sy, _, _]) => {
                                stroke.map(|[t, r, b, l]| [t * sy, r * sx, b * sy, l * sx])
                            }
                            _ => stroke,
                        };
                        if color[3] == 255
                            && xf.is_identity()
                            && layers::fractional_rect(
                                &mut surface,
                                dpr,
                                bounds(r),
                                stroke,
                                ink,
                                Some(*color),
                            )
                        {
                            consumed = Some(index + 1 + next);
                            continue;
                        }
                    }
                    rect(&mut surface, dpr, bounds(r), *color, xf)
                } else {
                    layers::round_rect(&mut surface, dpr, bounds(r), *radii, *widths, *color, xf)
                }
            }
            Command::Image { rect: r, resource } => {
                if !xf.is_identity() {
                    let src = target.images.get(*resource).ok_or("图片索引越界")?;
                    transformed_image(&mut surface, dpr, r, &Image::from_data_url(src)?, xf)?;
                    continue;
                }
                let (x, y) = ((r.x * dpr).round() as i32, (r.y * dpr).round() as i32);
                let (iw, ih) = (
                    ((r.x + r.width) * dpr - f64::from(x)).round() as u32,
                    ((r.y + r.height) * dpr - f64::from(y)).round() as u32,
                );
                if iw > 0 && ih > 0 {
                    let src = target.images.get(*resource).ok_or("图片索引越界")?;
                    let image = Image::from_data_url(src)?;
                    if let Some(bitmap) = image.native_png(iw, ih) {
                        image_at(&mut surface, bitmap, x, y);
                        continue;
                    }
                    let image = image.rasterize(iw, ih)?;
                    surface.draw_pixmap(
                        x,
                        y,
                        image.as_ref(),
                        &Default::default(),
                        Transform::identity(),
                        None,
                    );
                }
            }
            Command::GlyphRun {
                font,
                font_size,
                font_weight,
                color,
                glyphs,
                linear,
            } => {
                let face = faces
                    .get(*font)
                    .and_then(|f| f.rustybuzz_face(*font_weight))
                    .ok_or("未注册的字体")?;
                if color[3] == 0 {
                    continue;
                }
                let upem = f64::from(face.units_per_em());
                let scale = (*font_size * dpr / upem) as f32;
                // 合成粗体：Skia 在只含字号的字形空间里描边并填充（`kStrokeAndFill_Style`），
                // 描边宽度 = 字号 × fake_bold_scale(字号)；换算到字体单位即 upem × 比例。
                // 之后再施加切变、压缩与 DPR，所以描边放在轮廓的局部坐标中，与填充同一变换。
                let embolden = target.keys.get(*font).is_some_and(|key| key.synthetic_bold);
                let bold = embolden.then(|| {
                    let mut brush = Paint::default();
                    brush.set_color_rgba8(color[0], color[1], color[2], color[3]);
                    brush.anti_alias = true;
                    let stroke = tiny_skia::Stroke {
                        width: face.units_per_em() as f32
                            * fl_engine::fonts::font_match::fake_bold_scale(
                                fl_engine::fonts::cached_font_size(*font_size) as f32,
                            ),
                        ..tiny_skia::Stroke::default()
                    };
                    (brush, stroke)
                });
                // 加粗描边画在填充之上（同一颜色、同一变换）。
                let embolden_glyph = |surface: &mut Pixmap, gid: GlyphId, transform: Transform| {
                    if let Some((brush, stroke)) = &bold {
                        let mut outline = StrokeOutline::default();
                        face.outline_glyph(gid, &mut outline);
                        if let Some(path) = outline.0.finish() {
                            surface.stroke_path(&path, brush, stroke, transform, None);
                        }
                    }
                };
                let [a, b, c, d] = linear.map(|k| k as f32 * scale);
                if let Mode::General(xf) = mode {
                    // 带旋转、斜切的矩阵下，字形按 Skia 的规则栅格化：不做 hinting
                    // （`SkScalerContext_FreeType` 对非轴对齐矩阵关闭 hinting；轮廓本来就未 hinting），
                    // 设备原点两个轴都量化到四分之一像素相位；字形过大改画路径时不量化。
                    let full = xf.pre_concat(Transform::from_row(a, b, -c, -d, 0., 0.));
                    let em = |p: f32, q: f32| {
                        let (p, q) = (f64::from(p), f64::from(q));
                        (p * p + q * q).sqrt() * upem
                    };
                    let as_path = em(full.sx, full.ky) > transform_raster::GLYPH_PATH_THRESHOLD
                        || em(full.kx, full.sy) > transform_raster::GLYPH_PATH_THRESHOLD;
                    for glyph in glyphs {
                        let gid = GlyphId(glyph.glyph_id);
                        if gid.0 >= face.number_of_glyphs() {
                            return Err("字形编号越界".into());
                        }
                        let mut outline = Outline::default();
                        face.outline_glyph(gid, &mut outline);
                        let [x, y] = space.device_point(dpr, glyph.x, glyph.y);
                        let [x, y] = if as_path {
                            [x, y]
                        } else {
                            [
                                transform_raster::glyph_phase(x),
                                transform_raster::glyph_phase(y),
                            ]
                        };
                        let transform = Transform::from_row(
                            full.sx, full.ky, full.kx, full.sy, x as f32, y as f32,
                        );
                        aaa::fill_path_rgba(
                            &mut surface,
                            &outline.0,
                            aaa::FillType::WINDING,
                            transform,
                            *color,
                        );
                        embolden_glyph(&mut surface, gid, transform);
                    }
                    continue;
                }
                // 参考端 Chrome Linux 经 Skia 的 Fontations 后端出字形蒙版；能覆盖的字体与变换都按同一管线绘制。
                let run = glyph_mask::Run {
                    font: faces[*font],
                    font_index: *font,
                    font_weight: *font_weight,
                    font_size: *font_size,
                    dpr,
                    linear: *linear,
                    glyphs,
                    color: *color,
                    opaque_target: opaque_canvas
                        && !stack.iter().any(|e| matches!(e, Entry::Layer(..))),
                };
                // 字形蒙版管线不做合成粗体，加粗的字形改走轮廓。
                if !embolden && glyph_mask::draw(&mut surface, &mut text, &run)? {
                    continue;
                }
                let rounding = glyph_position_rounding(*linear, *font_size * dpr);
                for glyph in glyphs {
                    let gid = GlyphId(glyph.glyph_id);
                    if gid.0 >= face.number_of_glyphs() {
                        return Err("字形编号越界".into());
                    }
                    let mut outline = Outline::default();
                    face.outline_glyph(gid, &mut outline);
                    let path = outline.0;
                    let (x, y) = rounding.apply(glyph.x * dpr, glyph.y * dpr);
                    let transform = Transform::from_row(a, b, -c, -d, x, y);
                    aaa::fill_path_rgba(
                        &mut surface,
                        &path,
                        aaa::FillType::WINDING,
                        transform,
                        *color,
                    );
                    embolden_glyph(&mut surface, gid, transform);
                }
            }
            // 笔宽是标量，非等比缩放下不能改写坐标，与 `stroke` 一样总在原始命令上带矩阵绘制。
            Command::GlyphStroke { .. } => {
                let Command::GlyphStroke {
                    font,
                    font_size,
                    font_weight,
                    color,
                    width,
                    glyphs,
                    linear,
                } = raw
                else {
                    unreachable!("映射保持命令种类");
                };
                if color[3] == 0 || *width <= 0. || *font_size <= 0. {
                    continue;
                }
                let face = faces
                    .get(*font)
                    .and_then(|f| f.rustybuzz_face(*font_weight))
                    .ok_or("未注册的字体")?;
                let upem = f64::from(face.units_per_em());
                let scale = (*font_size * dpr / upem) as f32;
                let mut brush = Paint::default();
                brush.set_color_rgba8(color[0], color[1], color[2], color[3]);
                brush.anti_alias = true;
                // 笔宽在字体设计单位中给出，随字形变换一起映射到设备像素。
                let stroke = tiny_skia::Stroke {
                    width: (*width * upem / *font_size) as f32,
                    miter_limit: 4.,
                    line_cap: tiny_skia::LineCap::Butt,
                    line_join: tiny_skia::LineJoin::Miter,
                    dash: None,
                };
                let [a, b, c, d] = linear.map(|k| k as f32 * scale);
                let device = space.device(dpr);
                for glyph in glyphs {
                    let gid = GlyphId(glyph.glyph_id);
                    if gid.0 >= face.number_of_glyphs() {
                        return Err("字形编号越界".into());
                    }
                    let mut outline = StrokeOutline::default();
                    face.outline_glyph(gid, &mut outline);
                    if let Some(path) = outline.0.finish() {
                        let transform = device.pre_concat(Transform::from_row(
                            a,
                            b,
                            -c,
                            -d,
                            (glyph.x * dpr) as f32,
                            (glyph.y * dpr) as f32,
                        ));
                        surface.stroke_path(&path, &brush, &stroke, transform, None);
                    }
                }
            }
        }
    }
    if !stack.is_empty() {
        return Err("图层栈不平衡".into());
    }
    Ok(surface)
}

/// Skia 字形缓存按轴对齐方式决定的字形原点取整（`SkGlyphPositionRoundingSpec`）。
#[derive(Clone, Copy, Debug, PartialEq)]
enum GlyphRounding {
    /// 字形 x 轴映射到设备 x 轴：x 量化到 1/4 设备像素相位，y 取整到设备像素。
    AxisX,
    /// 字形 x 轴映射到设备 y 轴（侧转）：y 量化到 1/4 相位，x 取整。
    AxisY,
    /// 任意变换或按路径绘制的大字形：原点不取整。
    Exact,
}

impl GlyphRounding {
    fn apply(self, x: f64, y: f64) -> (f32, f32) {
        // 在 f64 中先取整，再收窄到 f32，避免远离原点时 f32 尾数把临界点推到下一相位。
        let pixel = |v: f64| (v + 0.5).floor() as f32;
        match self {
            Self::AxisX => (subpixel_phase(x), pixel(y)),
            Self::AxisY => (pixel(x), subpixel_phase(y)),
            Self::Exact => (x as f32, y as f32),
        }
    }
}

/// Skia 以 2 位亚像素缓存字形：加 1/8 后向下截到 1/4 设备像素（`kSubpixelRounding`）。
fn subpixel_phase(v: f64) -> f32 {
    ((4. * v + 0.5).floor() * 0.25) as f32
}

/// 参考端 Chromium 经 Skia 光栅化文字：字形先按缓存相位落位，同一相位的字形覆盖率相同，
/// 所以排版上相差不到 1/8 设备像素的两段文字画出的像素完全一致。规则取自
/// `SkScalerContext::computeAxisAlignmentForHText`（只看字形 x 轴的像），
/// 超过 `SkStrikeCommon::kSkSideTooBigForAtlas`（256 设备像素）的字形按路径绘制、原点不取整。
fn glyph_position_rounding(linear: Linear, device_size: f64) -> GlyphRounding {
    let [a, b, c, d] = linear;
    let extent = a.abs().max(b.abs()).max(c.abs()).max(d.abs()) * device_size;
    if extent > 256. {
        GlyphRounding::Exact
    } else if b == 0. && a != 0. {
        GlyphRounding::AxisX
    } else if a == 0. && b != 0. {
        GlyphRounding::AxisY
    } else {
        GlyphRounding::Exact
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_origins_follow_skia_cache_rounding() {
        // 横排：x 取 1/4 相位（1/8 处向正方向进位），y 取整到设备像素。
        let r = glyph_position_rounding([1., 0., 0., 1.], 32.);
        assert_eq!(r, GlyphRounding::AxisX);
        assert_eq!(r.apply(64.124, 10.49), (64.0, 10.0));
        assert_eq!(r.apply(64.125, 10.5), (64.25, 11.0));
        // 侧转：两轴互换。
        let r = glyph_position_rounding([0., 1., -1., 0.], 32.);
        assert_eq!(r, GlyphRounding::AxisY);
        assert_eq!(r.apply(10.5, 64.3), (11.0, 64.25));
        // 斜向变换与超过缓存上限的字形保持原位。
        let r = glyph_position_rounding([0.8, 0.6, -0.6, 0.8], 32.);
        assert_eq!(r.apply(1.3, 2.7), (1.3, 2.7));
        assert_eq!(
            glyph_position_rounding([1., 0., 0., 1.], 300.),
            GlyphRounding::Exact
        );
    }

    fn sample(commands: Vec<Command>) -> Pixmap {
        let frame = Frame {
            schema: SCHEMA.into(),
            viewport: [12., 12.],
            dpr: 1.5,
            fonts: Vec::new(),
            images: Vec::new(),
            commands,
        };
        draw(&frame, &FontRegistry::new()).unwrap()
    }

    fn shape(x: f64, width: f64, color: [u8; 4], widths: Option<[f64; 4]>) -> Command {
        Command::Box {
            rect: Bounds {
                x,
                y: 1.,
                width,
                height: 7.,
            },
            radii: [[0.; 2]; 4],
            widths,
            color,
        }
    }

    #[test]
    fn opaque_cover_removes_hidden_edge_but_respects_layer_boundaries() {
        let base = shape(1., 7., [255, 0, 0, 255], None);
        let front = shape(1., 7., [0, 128, 0, 255], None);
        let single = sample(vec![front.clone()]);
        let covered = sample(vec![
            base.clone(),
            shape(0., 3., [0; 4], None),
            front.clone(),
        ]);
        assert_eq!(single.data(), covered.data());
        let translucent = sample(vec![
            base,
            Command::Push {
                opacity: 0.5,
                clip: None,
            },
            front,
            Command::Pop,
        ]);
        assert_ne!(single.data(), translucent.data());
    }

    #[test]
    fn opaque_frame_and_fill_share_their_outer_coverage() {
        let paint = [0, 128, 0, 255];
        let canvas = shape(2., 6., paint, None);
        let border = shape(2., 6., [255; 4], Some([0., 0., 0., 1.]));
        let inset = shape(3., 5., paint, None);
        assert_eq!(
            sample(vec![canvas, border]).data(),
            sample(vec![inset]).data()
        );
    }

    #[test]
    fn png_at_native_size_clips_negative_offsets_and_uses_premultiplied_color() {
        let mut source = Pixmap::new(2, 1).unwrap();
        source
            .data_mut()
            .copy_from_slice(&[255, 0, 0, 255, 0, 0, 1, 8]);
        let mut target = Pixmap::new(2, 1).unwrap();
        target.fill(Color::from_rgba8(18, 18, 18, 255));
        image_at(&mut target, &source, -1, 0);
        assert_eq!(target.data(), &[17, 17, 18, 255, 18, 18, 18, 255]);
        image_at(&mut target, &source, i32::MIN, i32::MAX);
        assert_eq!(target.data(), &[17, 17, 18, 255, 18, 18, 18, 255]);
    }
}
