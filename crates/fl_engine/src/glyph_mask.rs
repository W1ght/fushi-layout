//! 按 Chrome Linux（Blink + Skia + Fontations）的文字蒙版管线绘制字形。
//!
//! 参考端是 Linux 上的 Chrome for Testing 158。网页字体（@font-face）经 Skia 的 Fontations 后端
//! （skrifa）取轮廓，Skia 自己把路径光栅化成蒙版，再由 CPU 光栅混合进画布。逐段对应的上游实现：
//!
//! - 渲染参数：Blink `WebFontRenderStyle::ApplyToSkFont` 在非全 hinting 时强制次像素定位，
//!   hinting 取系统（fontconfig 默认 hintslight）；无头模式按 DPR 1 查询，hinting 不因模拟 DPR 关闭；
//! - 轮廓（`SkTypeface_fontations.cpp` + `src/ports/fontations/src/hinting.rs`）：slight 对 glyf 字体
//!   强制 skrifa 自动 hinting，`Target::Smooth { mode: Light, symmetric_rendering: true }`，
//!   字号取矩阵分解（kVertical）后的 y 向缩放，其余变换作为剩余矩阵作用在路径上；
//!   这里直接依赖与 Chrome 158 相同版本的 skrifa 0.48.0（read-fonts 0.45.0），轮廓逐位相同；
//! - 字形缓存相位（`SkGlyphPositionRoundingSpec`）：横排 x 取 1/4 像素相位（先加 1/8 再向下取整），
//!   y 四舍五入到整像素；侧转文字两轴互换；次像素平移在剩余矩阵之后以浮点加到路径上；
//! - 蒙版格式（`SkScalerContext::MakeRecAndEffects`）：设备字号面积不超过 48² 且画在不透明画布上时
//!   用 LCD16，否则用 A8（Fontations 清掉了 kGenA8FromLCD）；
//! - 光栅化（`SkScalerContext::GenerateImageFromPath`）：LCD 先以 4 倍横向采样抗锯齿填充路径，
//!   再经 `pack4xHToMask` 的高斯 FIR 得到每像素 R、G、B；A8 直接抗锯齿填充；
//! - gamma（`SkMaskGamma`，Linux 上 `SK_GAMMA_EXPONENT=1.2`、`SK_GAMMA_CONTRAST=0.2`）：LCD 每通道
//!   按文字颜色分档查表后打包成 RGB565，A8 按亮度取一张表；
//! - 混合：LCD 按 `blend_lcd16(_opaque)` 以 5 位精度逐通道混合，A8 按 `blit_mask_d32_a8` 的
//!   `approxMulDiv255` 混合。

use fl_engine::display_list::PositionedGlyph;
use fl_engine::frame::Linear;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{
    DrawSettings, Engine, GlyphStyles, HintingInstance, HintingMode, HintingOptions,
    OutlineGlyphCollection, OutlinePen, SmoothMode, Target,
};
use skrifa::raw::types::F2Dot14;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashMap;
use std::sync::OnceLock;
use tiny_skia::Pixmap;

/// `SkTMaskGamma<3,3,3>`：8 张按亮度分档的校正表（`SkTMaskGamma_build_correcting_lut`）。
fn mask_gamma() -> &'static [[u8; 256]; 8] {
    static TABLES: OnceLock<[[u8; 256]; 8]> = OnceLock::new();
    TABLES.get_or_init(|| {
        // SkScalerContextRec 以内部定点保存：gamma 取 floor(1.2 × 64) / 64，对比度取 round(0.2 × 255) / 255。
        let gamma = ((1.2_f32 * 64.) as u8) as f32 / 64.;
        let contrast = ((0.2_f32 * 255. + 0.5) as u8) as f32 / 255.;
        let to_luma = |v: f32| libm::powf(v, gamma);
        let from_luma = |v: f32| libm::powf(v, 1. / gamma);
        let round = |v: f32| libm::floorf(v + 0.5) as i32;
        let mut tables = [[0_u8; 256]; 8];
        for (i, table) in tables.iter_mut().enumerate() {
            let i = i as u32;
            let lum = (i << 5) | (i << 2) | (i >> 1);
            let src = lum as f32 / 255.;
            let lin_src = to_luma(src);
            let dst = 1. - src;
            let lin_dst = to_luma(dst);
            let adjusted = contrast * lin_dst;
            for (j, slot) in table.iter_mut().enumerate() {
                let raw = j as f32 / 255.;
                let srca = raw + (1. - raw) * adjusted * raw;
                let value = if (src - dst).abs() < 1. / 256. {
                    round(255. * srca)
                } else {
                    let dsta = 1. - srca;
                    let lin_out = lin_src * srca + dsta * lin_dst;
                    let out = from_luma(lin_out);
                    round(255. * ((out - dst) / (src - dst)))
                };
                *slot = value.clamp(0, 255) as u8;
            }
        }
        tables
    })
}

/// `approxMulDiv255`：`(a·b + a) >> 8`。
#[inline]
fn mul_div255(a: u32, b: u32) -> u32 {
    (a * b + a) >> 8
}

/// `SkMulDiv255Round`。
#[inline]
pub(crate) fn mul_div255_round(a: u32, b: u32) -> u32 {
    let p = a * b + 128;
    (p + (p >> 8)) >> 8
}

/// 字形在设备空间的整数原点与 26.6 次像素偏移。
struct Placement {
    origin: [i64; 2],
    /// 设备像素中的次像素平移（1/4 像素的倍数）。
    offset: [f32; 2],
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    /// 不启用次像素定位：两轴都取整。
    None,
    /// 横排：x 取 1/4 像素相位。
    X,
    /// 侧转：y 取 1/4 像素相位。
    Y,
}

fn place(x: f64, y: f64, axis: Axis) -> Placement {
    let round = |v: f64| libm::floor(v + 0.5) as i64;
    let phase = |v: f64| {
        let v = v + 0.125;
        let whole = libm::floor(v);
        (
            whole as i64,
            (libm::floor((v - whole) * 4.) as i64).clamp(0, 3) as f32 * 0.25,
        )
    };
    match axis {
        Axis::None => Placement {
            origin: [round(x), round(y)],
            offset: [0., 0.],
        },
        Axis::X => {
            let (ix, sub) = phase(x);
            Placement {
                origin: [ix, round(y)],
                offset: [sub, 0.],
            }
        }
        Axis::Y => {
            let (iy, sub) = phase(y);
            Placement {
                origin: [round(x), iy],
                offset: [0., sub],
            }
        }
    }
}

/// Skia `VerbsPointsPen`：y 取反，丢掉与当前点重合的退化段，空轮廓不落 MoveTo。
pub(crate) struct Pen {
    builder: tiny_skia::PathBuilder,
    started: bool,
    current: (f32, f32),
}

impl Pen {
    pub(crate) fn new() -> Pen {
        Pen {
            builder: tiny_skia::PathBuilder::new(),
            started: false,
            current: (0., 0.),
        }
    }

    /// 收尾成路径；空轮廓返回 `None`。
    pub(crate) fn finish(self) -> Option<tiny_skia::Path> {
        self.builder.finish()
    }

    fn going_to(&mut self, to: (f32, f32)) {
        if !self.started {
            self.started = true;
            self.builder.move_to(self.current.0, self.current.1);
        }
        self.current = to;
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.started {
            self.builder.close();
            self.started = false;
        }
        self.current = (x, -y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = (x, -y);
        if self.current != p {
            self.going_to(p);
            self.builder.line_to(p.0, p.1);
        }
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (c, p) = ((cx, -cy), (x, -y));
        if self.current != c || self.current != p {
            self.going_to(p);
            self.builder.quad_to(c.0, c.1, p.0, p.1);
        }
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (a, b, p) = ((ax, -ay), (bx, -by), (x, -y));
        if self.current != a || self.current != b || self.current != p {
            self.going_to(p);
            self.builder.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
        }
    }
    fn close(&mut self) {
        if self.started {
            self.builder.close();
        }
    }
}

/// 一个字体（含字重对应的可变轴坐标）在本帧内复用的 skrifa 状态。
struct FaceState<'a> {
    outlines: OutlineGlyphCollection<'a>,
    coords: Vec<F2Dot14>,
    styles: OnceLock<GlyphStyles>,
    instances: HashMap<u32, Option<HintingInstance>>,
}

/// 一帧内按 (字体下标, 字重) 缓存的 skrifa 状态。
#[derive(Default)]
pub(crate) struct Cache<'a> {
    faces: HashMap<(usize, u16), Option<FaceState<'a>>>,
}

impl<'a> FaceState<'a> {
    fn new(data: &'a [u8], index: u32, weight: u16) -> Option<FaceState<'a>> {
        let font = FontRef::from_index(data, index).ok()?;
        // Blink 对可变字体按 font-weight 设置 wght 轴，坐标经 avar 归一化。
        let location = font.axes().location([("wght", f32::from(weight))]);
        Some(FaceState {
            outlines: font.outline_glyphs(),
            coords: location.coords().to_vec(),
            styles: OnceLock::new(),
            instances: HashMap::new(),
        })
    }

    /// `make_hinting_instance`（slight）或依赖指令的字体的 `make_mono_hinting_instance`。
    fn instance(&mut self, size: f32) -> Option<&HintingInstance> {
        let outlines = &self.outlines;
        let coords = LocationRef::new(&self.coords);
        let styles = &self.styles;
        self.instances
            .entry(size.to_bits())
            .or_insert_with(|| {
                if outlines.require_interpreter() {
                    return HintingInstance::new(
                        outlines,
                        Size::new(size),
                        coords,
                        HintingMode::Strong,
                    )
                    .ok();
                }
                let engine = match outlines.format() {
                    Some(skrifa::outline::OutlineGlyphFormat::Glyf) => Engine::Auto(Some(
                        styles.get_or_init(|| GlyphStyles::new(outlines)).clone(),
                    )),
                    _ => Engine::AutoFallback,
                };
                let options = HintingOptions {
                    engine,
                    target: Target::Smooth {
                        mode: SmoothMode::Light,
                        symmetric_rendering: true,
                        preserve_linear_metrics: false,
                    },
                };
                HintingInstance::new(outlines, Size::new(size), coords, options).ok()
            })
            .as_ref()
    }
}

/// 一次文字绘制的参数。
pub(crate) struct Run<'a> {
    pub(crate) font: &'a fl_engine::fonts::LoadedFont,
    /// 帧内字体下标，用作缓存键。
    pub(crate) font_index: usize,
    pub(crate) font_weight: u16,
    pub(crate) font_size: f64,
    pub(crate) dpr: f64,
    pub(crate) linear: Linear,
    pub(crate) glyphs: &'a [PositionedGlyph],
    pub(crate) color: [u8; 4],
    /// 画布不透明且未进入透明度分组时，Skia 才保留 LCD 文字。
    pub(crate) opaque_target: bool,
}

/// `pack4xHToMask` 的高斯 FIR 系数（R、G、B 三个次像素各一组，作用于 4 倍横向采样）。
const LCD_FIR: [[u32; 12]; 3] = [
    [
        0x03, 0x0b, 0x1c, 0x33, 0x40, 0x39, 0x24, 0x10, 0x05, 0x01, 0x00, 0x00,
    ],
    [
        0x00, 0x02, 0x08, 0x16, 0x2b, 0x3d, 0x3d, 0x2b, 0x16, 0x08, 0x02, 0x00,
    ],
    [
        0x00, 0x00, 0x01, 0x05, 0x10, 0x24, 0x39, 0x40, 0x33, 0x1c, 0x0b, 0x03,
    ],
];

/// 字形路径（设备像素，y 轴向下，相对整数原点）及其 `roundOut` 后的整数包围盒。
struct DevicePath {
    path: tiny_skia::Path,
    bounds: [i32; 4],
}

fn device_path(path: tiny_skia::Path) -> Option<DevicePath> {
    let b = path.bounds();
    let bounds = [
        libm::floorf(b.left()) as i32,
        libm::floorf(b.top()) as i32,
        libm::ceilf(b.right()) as i32,
        libm::ceilf(b.bottom()) as i32,
    ];
    if bounds[0] >= bounds[2] || bounds[1] >= bounds[3] {
        return None;
    }
    Some(DevicePath { path, bounds })
}

/// Skia 以抗锯齿填充路径得到的 A8 覆盖率（`skcpu::Draw::drawPath` + `SkA8Blitter`）。
/// `scale_x` 为 LCD 时的横向采样倍数。返回行优先的覆盖率与宽度。
fn coverage(path: &DevicePath, scale_x: i32) -> (Vec<u8>, usize) {
    let [l, t, r, b] = path.bounds;
    let width = ((r - l) * scale_x) as u32;
    let height = (b - t) as u32;
    if width == 0 || height == 0 {
        return (Vec::new(), 0);
    }
    let transform = tiny_skia::Transform::from_row(
        scale_x as f32,
        0.,
        0.,
        1.,
        -(l * scale_x) as f32,
        -t as f32,
    );
    (
        crate::aaa::fill_path(&path.path, transform, width, height),
        width as usize,
    )
}

/// 直立竖排字形的竖向修正（CSS px）：Blink 实际顶边 `-bounds.top` 与布局估计 `ceil(yMax · 字号 / upem)` 之差。
/// `bounds` 是 CSS 字号、次像素偏移 0、slight hinting 下的字形路径包围盒 roundOut（`SkGlyph` 的整数边界）。
fn vertical_ink_shift(
    state: &mut FaceState<'_>,
    design: &rustybuzz::Face<'_>,
    glyph_id: u16,
    css_size: f32,
) -> f64 {
    let Some(bbox) = design.glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(glyph_id)) else {
        return 0.;
    };
    let Some(outline) = state.outlines.get(GlyphId::new(u32::from(glyph_id))) else {
        return 0.;
    };
    let coords = state.coords.clone();
    let settings = match state.instance(css_size) {
        Some(instance) => DrawSettings::hinted(instance, false),
        None => DrawSettings::unhinted(Size::new(css_size), LocationRef::new(&coords)),
    };
    let mut pen = Pen::new();
    if outline.draw(settings, &mut pen).is_err() {
        return 0.;
    }
    let Some(path) = pen.finish() else {
        return 0.;
    };
    let ink_top = f64::from(libm::floorf(path.bounds().top()));
    let scale = f64::from(css_size) / f64::from(design.units_per_em());
    let estimated = libm::ceil(f64::from(bbox.y_max) * scale);
    -ink_top - estimated
}

/// `pack4xHToMask`：四倍横向采样经三组 FIR 得到每像素 R、G、B 覆盖率；输出宽度为采样宽 / 4 + 2。
fn pack_4x(samples: &[u8], sample_width: usize) -> Vec<[u8; 3]> {
    let rows = if sample_width == 0 {
        0
    } else {
        samples.len() / sample_width
    };
    let out_width = sample_width / 4 + 2;
    let mut out = Vec::with_capacity(out_width * rows);
    for row in samples.chunks_exact(sample_width.max(1)).take(rows) {
        let mut sample_x: isize = -4;
        while sample_x < sample_width as isize + 4 {
            let mut fir = [0_u32; 3];
            let start = (sample_x - 4).max(0);
            let end = (sample_x + 8).min(sample_width as isize);
            for index in start..end {
                let coeff = (index - (sample_x - 4)) as usize;
                let value = u32::from(row[index as usize]);
                for (sub, f) in fir.iter_mut().enumerate() {
                    *f += LCD_FIR[sub][coeff] * value;
                }
            }
            out.push(fir.map(|f| (f / 0x100).min(255) as u8));
            sample_x += 4;
        }
    }
    out
}

/// 按 Chrome Linux 的管线绘制一段字形。返回 `Ok(false)` 表示该字体或变换不在本管线覆盖范围内，
/// 调用方应改用通用路径。
pub(crate) fn draw<'a>(
    surface: &mut Pixmap,
    cache: &mut Cache<'a>,
    run: &Run<'a>,
) -> Result<bool, String> {
    let [a, b, c, d] = run.linear;
    let horizontal = b == 0. && run.glyphs.iter().all(|g| g.y_advance == 0.);
    // Blink 字体缓存把字号截断到 1/100 CSS px；竖排直立的字形由画布逆旋转，不经过这一步。
    let size = if horizontal {
        fl_engine::fonts::cached_font_size(run.font_size)
    } else {
        run.font_size
    } as f32;
    let dpr = run.dpr as f32;
    // computeMatrices(kVertical)：y 向缩放作字号，剩余矩阵 (m0, m1, m2, m3) 作用在 y 轴向下的路径上：
    // x' = m0·x + m2·y，y' = m1·x + m3·y。
    let (sy, remaining, axis) = if b == 0. && c == 0. && a > 0. && d > 0. {
        (d as f32, [(a / d) as f32, 0., 0., 1.], Axis::X)
    } else if a == 0. && d == 0. && b > 0. && b == -c {
        (b as f32, [0., 1., -1., 0.], Axis::Y)
    } else {
        return Ok(false);
    };
    let Some(state) = cache
        .faces
        .entry((run.font_index, run.font_weight))
        .or_insert_with(|| FaceState::new(&run.font.data, run.font.face_index, run.font_weight))
    else {
        return Ok(false);
    };
    let font =
        FontRef::from_index(&run.font.data, run.font.face_index).map_err(|e| e.to_string())?;
    // 位图彩色字形（CBDT / sbix）不在本管线内；COLR 字形逐个走 colr 模块（ARGB 字形图）。
    if font
        .table_data(skrifa::raw::types::Tag::new(b"CBDT"))
        .is_some()
        || font
            .table_data(skrifa::raw::types::Tag::new(b"sbix"))
            .is_some()
    {
        return Ok(false);
    }
    let has_colr = font
        .table_data(skrifa::raw::types::Tag::new(b"COLR"))
        .is_some();
    let ppem = size * dpr * sy;
    if ppem <= 0. {
        return Ok(true);
    }
    let lcd = run.opaque_target && (ppem * remaining[0]) * ppem <= 48. * 48.;
    let width = surface.width() as i64;
    let height = surface.height() as i64;
    let color = run.color;
    let tables = mask_gamma();
    let [lut_r, lut_g, lut_b] =
        [color[0], color[1], color[2]].map(|v| &tables[usize::from(v >> 5)]);
    // A8 的预混表按亮度（SkComputeLuminance）取一张。
    let luminance =
        (u32::from(color[0]) * 54 + u32::from(color[1]) * 183 + u32::from(color[2]) * 19) >> 8;
    let lut_a8 = &tables[(luminance >> 5) as usize];
    // 直立竖排：Blink 的竖排原点（`OpenTypeVerticalData::GetVerticalTranslationsForGlyphs`，无 VORG 时）
    // 取 `SkFontGetBoundsForGlyph` 的顶边，即 CSS 字号下经 slight hinting 的轮廓包围盒 roundOut；
    // 布局只能按设计轮廓 yMax 估计整数顶边，这里换成 Fontations 的实际顶边。
    let upright_vertical = run.glyphs.iter().all(|g| g.x_advance == 0.)
        && run.glyphs.iter().any(|g| g.y_advance < 0.)
        && font
            .table_data(skrifa::raw::types::Tag::new(b"glyf"))
            .is_some()
        && font
            .table_data(skrifa::raw::types::Tag::new(b"vmtx"))
            .is_some()
        && font
            .table_data(skrifa::raw::types::Tag::new(b"VORG"))
            .is_none();
    let design = if upright_vertical {
        run.font.rustybuzz_face(run.font_weight)
    } else {
        None
    };
    let css_size = libm::floorf(run.font_size as f32 * 100.) / 100.;
    for glyph in run.glyphs {
        let glyph_id = GlyphId::new(u32::from(glyph.glyph_id));
        if has_colr && crate::colr::has_color_glyph(&font, glyph_id) {
            // 彩色字形图不带次像素平移，只取字形原点的整数部分。
            let ink_shift = match &design {
                Some(design) => {
                    crate::colr::ink_top(&font, LocationRef::new(&state.coords), glyph_id, css_size)
                        .and_then(|top| {
                            let bbox = design.glyph_bounding_box(
                                rustybuzz::ttf_parser::GlyphId(glyph.glyph_id),
                            )?;
                            let scale = f64::from(css_size) / f64::from(design.units_per_em());
                            Some(-f64::from(top) - libm::ceil(f64::from(bbox.y_max) * scale))
                        })
                        .unwrap_or(0.)
                }
                None => 0.,
            };
            let placement = place(glyph.x * run.dpr, (glyph.y + ink_shift) * run.dpr, axis);
            let color_run = crate::colr::ColorGlyphRun {
                font: &font,
                outlines: &state.outlines,
                coords: LocationRef::new(&state.coords),
                glyph: glyph_id,
                ppem,
                remaining,
                origin: placement.origin,
                color,
            };
            if crate::colr::draw(surface, &color_run) {
                continue;
            }
        }
        let Some(outline) = state.outlines.get(glyph_id) else {
            return Err("字形编号越界".into());
        };
        let coords = state.coords.clone();
        let settings = match state.instance(ppem) {
            Some(instance) => DrawSettings::hinted(instance, false),
            None => DrawSettings::unhinted(Size::new(ppem), LocationRef::new(&coords)),
        };
        let mut pen = Pen::new();
        if outline.draw(settings, &mut pen).is_err() {
            continue;
        }
        let Some(path) = pen.finish() else {
            continue;
        };
        let ink_shift = match &design {
            Some(design) => vertical_ink_shift(state, design, glyph.glyph_id, css_size),
            None => 0.,
        };
        let placement = place(glyph.x * run.dpr, (glyph.y + ink_shift) * run.dpr, axis);
        let [m0, m1, m2, m3] = remaining;
        let [dx, dy] = placement.offset;
        let path = if remaining == [1., 0., 0., 1.] {
            path
        } else {
            match path.transform(tiny_skia::Transform::from_row(m0, m1, m2, m3, 0., 0.)) {
                Some(p) => p,
                None => continue,
            }
        };
        let path = if dx == 0. && dy == 0. {
            path
        } else {
            match path.transform(tiny_skia::Transform::from_translate(dx, dy)) {
                Some(p) => p,
                None => continue,
            }
        };
        let Some(path) = device_path(path) else {
            continue;
        };
        let [ox, oy] = placement.origin;
        let [l, top, _, _] = path.bounds;
        if lcd {
            let (samples, sample_width) = coverage(&path, 4);
            let pixels = pack_4x(&samples, sample_width);
            let cols = sample_width / 4 + 2;
            for (row, line) in pixels.chunks_exact(cols).enumerate() {
                let dy = oy + i64::from(top) + row as i64;
                if dy < 0 || dy >= height {
                    continue;
                }
                for (col, rgb) in line.iter().enumerate() {
                    let dx = ox + i64::from(l) - 1 + col as i64;
                    if dx < 0 || dx >= width {
                        continue;
                    }
                    // 预混表 → RGB565；blend_lcd16：绿色 6 位右移成 5 位。
                    let mask = [
                        u32::from(lut_r[usize::from(rgb[0])] >> 3),
                        u32::from(lut_g[usize::from(rgb[1])] >> 2) >> 1,
                        u32::from(lut_b[usize::from(rgb[2])] >> 3),
                    ];
                    if mask == [0; 3] {
                        continue;
                    }
                    let i = (dy * width + dx) as usize * 4;
                    blend_lcd(&mut surface.data_mut()[i..i + 4], color, mask);
                }
            }
        } else {
            let (cover, cols) = coverage(&path, 1);
            if cols == 0 {
                continue;
            }
            for (row, line) in cover.chunks_exact(cols).enumerate() {
                let dy = oy + i64::from(top) + row as i64;
                if dy < 0 || dy >= height {
                    continue;
                }
                for (col, &aa) in line.iter().enumerate() {
                    let aa = lut_a8[usize::from(aa)];
                    let dx = ox + i64::from(l) + col as i64;
                    if aa == 0 || dx < 0 || dx >= width {
                        continue;
                    }
                    let i = (dy * width + dx) as usize * 4;
                    blend_a8(&mut surface.data_mut()[i..i + 4], color, u32::from(aa));
                }
            }
        }
    }
    Ok(true)
}

/// `blend_lcd16_opaque` / `blend_lcd16`：目标为预乘 RGBA8。
fn blend_lcd(dst: &mut [u8], color: [u8; 4], mask: [u32; 3]) {
    let upscale = |v: u32| v + (v >> 4);
    let blend = |src: i32, dst: i32, scale: u32| (dst + (((src - dst) * scale as i32) >> 5)) as u8;
    let mut m = mask.map(upscale);
    let alpha = color[3];
    let mask_a = if alpha == 255 {
        m[0].max(m[1]).max(m[2])
    } else {
        let src_a = u32::from(alpha) + 1;
        m = m.map(|v| v * src_a >> 8);
        if u32::from(alpha) < u32::from(dst[3]) {
            m[0].min(m[1]).min(m[2])
        } else {
            m[0].max(m[1]).max(m[2])
        }
    };
    for ch in 0..3 {
        dst[ch] = blend(i32::from(color[ch]), i32::from(dst[ch]), m[ch]);
    }
    dst[3] = blend(255, i32::from(dst[3]), mask_a);
}

/// `blit_mask_d32_a8`：不透明颜色走 `s·aa + d·(1−aa)`，半透明颜色先预乘。
fn blend_a8(dst: &mut [u8], color: [u8; 4], aa: u32) {
    let alpha = u32::from(color[3]);
    let src = [
        mul_div255_round(u32::from(color[0]), alpha),
        mul_div255_round(u32::from(color[1]), alpha),
        mul_div255_round(u32::from(color[2]), alpha),
        alpha,
    ];
    if alpha == 255 {
        for ch in 0..4 {
            dst[ch] = (mul_div255(src[ch], aa) + mul_div255(u32::from(dst[ch]), 255 - aa)) as u8;
        }
    } else {
        let left = src.map(|s| mul_div255(s, aa));
        for ch in 0..4 {
            dst[ch] = (left[ch] + mul_div255(u32::from(dst[ch]), 255 - left[3])) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcd_blend_reproduces_skia_five_bit_steps() {
        // 文字色 #111 在白底上，5 位覆盖 1、2、3 级分别得到 247、240、232。
        for (level, want) in [(1, 247), (2, 240), (3, 232)] {
            let mut px = [255, 255, 255, 255];
            blend_lcd(&mut px, [17, 17, 17, 255], [level, 0, 0]);
            assert_eq!(px, [want, 255, 255, 255]);
        }
    }

    #[test]
    fn subpixel_phase_rounds_to_quarter_pixel() {
        let p = place(10.12, 5.5, Axis::X);
        assert_eq!(p.origin, [10, 6]);
        assert_eq!(p.offset, [0., 0.]);
        let p = place(10.13, 5.49, Axis::X);
        assert_eq!(p.origin, [10, 5]);
        assert_eq!(p.offset, [0.25, 0.]);
        let p = place(10.9, 0., Axis::X);
        assert_eq!(p.origin, [11, 0]);
        assert_eq!(p.offset, [0., 0.]);
    }

    #[test]
    fn lcd_fir_spreads_a_full_sample_block() {
        // 一个像素宽的满覆盖（4 个采样）经三组 FIR 后，中间像素三通道都饱和，两侧只剩边缘。
        let samples = [255_u8; 4];
        let out = pack_4x(&samples, 4);
        assert_eq!(out.len(), 3);
        assert_eq!(out[1], [255, 255, 255]);
        assert!(out[0][2] > out[0][0] && out[2][0] > out[2][2]);
    }
}
