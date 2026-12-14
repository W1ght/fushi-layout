//! fl-display/1：与对照树独立的绘制协议。字体按文件摘要和 face index 寻址。
use crate::{
    display_list::{DisplayItem, PositionedGlyph},
    dom::NodeId,
    fonts::{FontRegistry, LoadedFont},
    fragments::Rect,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

// 预栅格化的阴影和渐变共用同一套圆角轮廓与设备分块。
#[cfg(all(windows, feature = "windows-skia"))]
use crate::fragments::Rect as Bounds;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "skia_contour.rs"]
pub(crate) mod skia_contour;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "skia_tiles.rs"]
pub(crate) mod tiles;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "windows_marks.rs"]
mod windows_marks;

pub const SCHEMA: &str = "fl-display/1";
pub type Radii = [[f64; 2]; 4];
pub type Linear = [f64; 4];
pub(crate) const IDENTITY: Linear = [1., 0., 0., 1.];
pub(crate) const SIDEWAYS: Linear = [0., 1., -1., 0.];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Frame {
    pub schema: String,
    pub viewport: [f64; 2],
    pub dpr: f64,
    pub fonts: Vec<FontKey>,
    pub images: Vec<String>,
    pub commands: Vec<Command>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FontKey {
    pub family: String,
    pub sha256: String,
    pub face_index: u32,
}

impl FontKey {
    fn digest(font: &LoadedFont) -> String {
        format!("{:x}", Sha256::digest(font.data.as_slice()))
    }
    pub fn verify(&self, font: &LoadedFont) -> bool {
        self.face_index == font.face_index && self.sha256 == Self::digest(font)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Clip {
    pub rect: Rect,
    pub radii: Radii,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Push {
        opacity: f64,
        clip: Option<Clip>,
    },
    Pop,
    Box {
        rect: Rect,
        radii: Radii,
        widths: Option<[f64; 4]>,
        color: [u8; 4],
    },
    Image {
        resource: usize,
        rect: Rect,
    },
    // 每个字形的原点已在视口坐标系中；线性变换只作用于相对原点的字形轮廓。
    GlyphRun {
        font: usize,
        font_size: f64,
        font_weight: u16,
        color: [u8; 4],
        linear: Linear,
        glyphs: Vec<PositionedGlyph>,
    },
}

type RasterResult = Result<Option<(Rect, tiny_skia::Pixmap)>, String>;
#[derive(Clone, Copy, Default)]
pub(crate) enum RasterMode {
    #[default]
    Portable,
    #[cfg(all(windows, feature = "windows-skia"))]
    Windows,
}
type RasterTask = Box<dyn FnOnce(f64, [f64; 2], RasterMode) -> RasterResult>;

// 旧的显示列表与新命令由同一次布局产生，旧调用方无需反序列化新格式。
#[derive(Default)]
pub(crate) struct Scene {
    pub(crate) mode: RasterMode,
    #[cfg(all(windows, feature = "windows-skia"))]
    pub(crate) isolate_scroll: bool,
    // 只保存到命令物化为止，不改变帧格式或跨端坐标。
    #[cfg(all(windows, feature = "windows-skia"))]
    vertical_marks: Vec<(usize, [f64; 2])>,
    pub legacy: Vec<DisplayItem>,
    pub commands: Vec<Command>,
    pub images: Vec<String>,
    dpr: f64,
    families: Vec<String>,
    rasters: Vec<(usize, RasterTask)>,
    /// 子文档帧引用、本文档注册表里没有的字体（帧内键, 字体）。排版结束后由流水线并入注册表。
    pub(crate) foreign_fonts: Vec<(String, LoadedFont)>,
}
/// 分别对齐四条边，避免相邻盒出现缝隙。CSS 盒先对齐到 CSS 像素，
/// 已经变换的盒保留映射后的精度，装饰线保留独立笔划坐标。
pub(crate) fn snapped(rect: Rect, scale: f64) -> Rect {
    let snap = |v: f64| (v * scale + 0.5).floor() / scale;
    let x = snap(rect.x);
    let y = snap(rect.y);
    Rect {
        x,
        y,
        width: snap(rect.x + rect.width) - x,
        height: snap(rect.y + rect.height) - y,
    }
}

fn mix_border(a: [u8; 4], b: [u8; 4], coverage: f64) -> [u8; 4] {
    let alpha_a = f64::from(a[3]) * (1. - coverage);
    let alpha_b = f64::from(b[3]) * coverage;
    let alpha = alpha_a + alpha_b;
    if alpha <= 0. {
        return [0; 4];
    }
    let mut color = [0; 4];
    for i in 0..3 {
        color[i] = ((alpha_a * f64::from(a[i]) + alpha_b * f64::from(b[i])) / alpha) as u8;
    }
    color[3] = alpha.round() as u8;
    color
}

impl Scene {
    #[cfg(all(windows, feature = "windows-skia"))]
    pub fn can_composite_scroll(&self, opaque: bool) -> bool {
        opaque || self.dpr >= 1.5
    }

    pub fn new(dpr: f64, mode: RasterMode) -> Self {
        Self {
            dpr,
            mode,
            ..Self::default()
        }
    }

    pub fn background_item(&mut self, rect: Rect, radii: Radii, color: [u8; 4], transformed: bool) {
        let rect = if transformed { rect } else { snapped(rect, 1.) };
        self.box_item(rect, radii, None, color);
    }

    /// 同色边框保持一条命令。分色时只细分相邻边交界处，避免半透明角被画两遍。
    pub fn border_item(
        &mut self,
        rect: Rect,
        radii: Radii,
        widths: [f64; 4],
        colors: [[u8; 4]; 4],
        transformed: bool,
    ) {
        // 变换已作用在局部 CSS 像素网格上，不能将映射后的半像素边缘再次取整。
        let snap = |r| if transformed { r } else { snapped(r, 1.) };
        let [t, r, b, l] = widths;
        let inner = snap(Rect {
            x: rect.x + l,
            y: rect.y + t,
            width: rect.width - l - r,
            height: rect.height - t - b,
        });
        let rect = snap(rect);
        let widths = [
            inner.y - rect.y,
            rect.x + rect.width - inner.x - inner.width,
            rect.y + rect.height - inner.y - inner.height,
            inner.x - rect.x,
        ];
        let Some(first) = widths.iter().position(|w| *w > 0.) else {
            return;
        };
        if (0..4).all(|i| widths[i] <= 0. || colors[i] == colors[first]) {
            self.box_item(rect, radii, Some(widths), colors[first]);
            return;
        }

        let [t, r, b, l] = widths;
        let Rect {
            x,
            y,
            width: w,
            height: h,
        } = rect;
        // 圆角需要保留完整的内外曲线。按边带裁剪同一条环形路径，四个带互不重叠。
        // Windows 原生绘制端的直角多色边框也走这条路，由 skia_border 按 Blink 逐边画斜接。
        // 与 skia_border::Ring::from_commands 的识别条件一致；不满足时仍走下面的分色带。
        let native = self.native_border_joins() && w > l + r && h > t + b;
        if radii != [[0.; 2]; 4] || native {
            let bands = [
                [x, y, w, t],
                [x + w - r, y + t, r, h - t - b],
                [x, y + h - b, w, b],
                [x, y + t, l, h - t - b],
            ];
            for (i, [x, y, width, height]) in bands.into_iter().enumerate() {
                // 直角原生路径要四条带齐全，skia_border 才能识别整圈边框并按边画斜接。
                if (width <= 0. || height <= 0. || colors[i][3] == 0) && radii != [[0.; 2]; 4] {
                    continue;
                }
                let band = Rect {
                    x,
                    y,
                    width,
                    height,
                };
                self.commands.push(Command::Push {
                    opacity: 1.,
                    clip: Some(Clip {
                        rect: band,
                        radii: [[0.; 2]; 4],
                    }),
                });
                self.commands.push(Command::Box {
                    rect,
                    radii,
                    widths: Some(widths),
                    color: colors[i],
                });
                self.commands.push(Command::Pop);
                self.legacy.push(DisplayItem::FillRect {
                    rect: band.into(),
                    color: colors[i],
                });
            }
            return;
        }

        let bands = [
            [x + l, y, w - l - r, t],
            [x + w - r, y + t, r, h - t - b],
            [x + l, y + h - b, w - l - r, b],
            [x, y + t, l, h - t - b],
        ];
        for (bounds, color) in bands.into_iter().zip(colors) {
            self.band(bounds, color);
        }
        let [top, right, bottom, left] = colors;
        for (corner, a, c) in [
            ([x, y, l, t], top, left),
            ([x + w, y, -r, t], top, right),
            ([x + w, y + h, -r, -b], bottom, right),
            ([x, y + h, l, -b], bottom, left),
        ] {
            self.join(corner, a, c);
        }
    }

    /// Windows 原生绘制端用 Skia 按 Blink 的边多边形裁剪画斜接（skia_border）。
    #[cfg(all(windows, feature = "windows-skia"))]
    fn native_border_joins(&self) -> bool {
        matches!(self.mode, RasterMode::Windows)
    }

    #[cfg(not(all(windows, feature = "windows-skia")))]
    fn native_border_joins(&self) -> bool {
        false
    }

    fn band(&mut self, [x, y, width, height]: [f64; 4], color: [u8; 4]) {
        if width > 0. && height > 0. && color[3] != 0 {
            self.box_item(
                Rect {
                    x,
                    y,
                    width,
                    height,
                },
                [[0.; 2]; 4],
                None,
                color,
            );
        }
    }

    /// 把外角到内角的分色线转换为横向色带。先把端点对齐到设备像素，
    /// 再按分色线在像素中的覆盖面积混合两边的预乘色。超大边框限制分段数。
    fn join(&mut self, [x, y, w, h]: [f64; 4], top: [u8; 4], side: [u8; 4]) {
        let dpr = self.dpr;
        let px = |v: f64| (v * dpr).round();
        let (x0, y0) = (px(x), px(y));
        let (dx, dy) = (px(x + w) - x0, px(y + h) - y0);
        if dx == 0. || dy == 0. || !dx.is_finite() || !dy.is_finite() {
            return;
        }
        if top == side {
            self.band([x.min(x + w), y.min(y + h), w.abs(), h.abs()], top);
            return;
        }
        let (nx, ny) = (dx.abs().min(64.), dy.abs().min(64.));
        let mut strip = |j: f64, s: f64, e: f64, color: [u8; 4]| {
            let (x1, x2) = (x0 + dx * s / nx, x0 + dx * e / nx);
            let (y1, y2) = (y0 + dy * j / ny, y0 + dy * (j + 1.) / ny);
            self.band(
                [
                    x1.min(x2) / dpr,
                    y1.min(y2) / dpr,
                    (x2 - x1).abs() / dpr,
                    (y2 - y1).abs() / dpr,
                ],
                color,
            );
        };
        for j in 0..ny as usize {
            let j = j as f64;
            let (start, end) = (nx * j / ny, nx * (j + 1.) / ny);
            strip(j, 0., start.floor(), side);
            for i in start.floor() as usize..end.ceil() as usize {
                let i = i as f64;
                // 线段 x 从 start 到 end，像素列 [i,i+1] 上对 clamp(x-i,0,1) 积分。
                let integrate = |x: f64| {
                    let t = (x - i).max(0.);
                    if t < 1. {
                        t * t / 2.
                    } else {
                        t - 0.5
                    }
                };
                let f = (integrate(end) - integrate(start)) / (end - start);
                strip(j, i, i + 1., mix_border(top, side, f));
            }
            strip(j, end.ceil(), nx, top);
        }
    }

    pub fn box_item(&mut self, rect: Rect, radii: Radii, widths: Option<[f64; 4]>, color: [u8; 4]) {
        self.commands.push(Command::Box {
            rect,
            radii,
            widths,
            color,
        });
        self.legacy.push(match widths {
            None => DisplayItem::FillRect {
                rect: rect.into(),
                color,
            },
            Some(widths) => DisplayItem::BorderRect {
                rect: rect.into(),
                widths,
                color,
            },
        });
    }
    /// 仅在请求 fl-display 帧时生成栅格资源。此处记录命令插入点，纯几何与旧列表不编码 PNG。
    pub fn raster_with_mode<F>(&mut self, task: F)
    where
        F: FnOnce(f64, [f64; 2], RasterMode) -> RasterResult + 'static,
    {
        self.rasters.push((self.commands.len(), Box::new(task)));
    }

    fn materialize(
        &mut self,
        dpr: f64,
        viewport: [f64; 2],
        mode: RasterMode,
    ) -> Result<(), String> {
        if self.rasters.is_empty() {
            return Ok(());
        }
        let mut budget = 64 * 1024 * 1024u64;
        let mut pending = std::mem::take(&mut self.commands)
            .into_iter()
            .enumerate()
            .peekable();
        self.commands.reserve(pending.len() + self.rasters.len());
        for (index, task) in std::mem::take(&mut self.rasters) {
            while pending.peek().is_some_and(|(i, _)| *i < index) {
                self.commands.push(pending.next().unwrap().1);
            }
            let Some((rect, pixmap)) = task(dpr, viewport, mode)? else {
                continue;
            };
            let area = u64::from(pixmap.width()) * u64::from(pixmap.height());
            if area > crate::images::MAX_PIXELS || area > budget {
                return Err("绘制帧生成图片超出像素预算".into());
            }
            budget -= area;
            self.raster_tiles(rect, &pixmap)?;
        }
        self.commands.extend(pending.map(|(_, cmd)| cmd));
        Ok(())
    }

    /// 对生成资源按物理像素分片，单张预留一半编码预算给 PNG 行过滤和容器。
    /// 先按完整背景计算色标、圆角和抖动，再切片，避免每片重启渐变或重复边缘。
    fn raster_tiles(&mut self, rect: Rect, image: &tiny_skia::Pixmap) -> Result<(), String> {
        let (w, h) = (image.width(), image.height());
        let max_area = (crate::images::MAX_BYTES / 8) as u32;
        if u64::from(w) * u64::from(h) <= u64::from(max_area) {
            return self.encode_tile(rect, image);
        }
        // 优先连续扫描行。极宽的单行也必须能单独按列切开。
        let tile_w = w.min(max_area);
        let tile_h = max_area / tile_w;
        let sx = rect.width / f64::from(w);
        let sy = rect.height / f64::from(h);
        for y in (0..h).step_by(tile_h as usize) {
            let th = tile_h.min(h - y);
            for x in (0..w).step_by(tile_w as usize) {
                let tw = tile_w.min(w - x);
                let mut tile = tiny_skia::Pixmap::new(tw, th).ok_or("无法分配绘制资源切片")?;
                let bytes = tw as usize * 4;
                for (row, dst) in tile.data_mut().chunks_exact_mut(bytes).enumerate() {
                    let start = ((y as usize + row) * w as usize + x as usize) * 4;
                    dst.copy_from_slice(&image.data()[start..start + bytes]);
                }
                self.encode_tile(
                    Rect {
                        x: rect.x + f64::from(x) * sx,
                        y: rect.y + f64::from(y) * sy,
                        width: f64::from(tw) * sx,
                        height: f64::from(th) * sy,
                    },
                    &tile,
                )?;
            }
        }
        Ok(())
    }

    fn encode_tile(&mut self, rect: Rect, pixmap: &tiny_skia::Pixmap) -> Result<(), String> {
        let png = pixmap
            .encode_png()
            .map_err(|e| format!("绘制资源编码失败：{e}"))?;
        if png.len() > crate::images::MAX_BYTES {
            return Err("绘制资源超过图片字节上限".into());
        }
        let mut src = String::from("data:image/png;base64,");
        STANDARD.encode_string(&png, &mut src);
        self.image(&src, rect);
        Ok(())
    }

    /// img 的矢量内容在分数设备像素边界上需要抗锯齿裁剪。整数边界由原生图像
    /// 自己的视口处理，避免无效的外层保存改变后续分块光栅化。
    pub fn replaced_svg(&mut self, src: &str, rect: Rect) {
        let fractional = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height]
            .iter()
            .any(|v| (v * self.dpr).fract() != 0.);
        if fractional {
            self.commands.push(Command::Push {
                opacity: 1.,
                clip: Some(Clip {
                    rect,
                    radii: [[0.; 2]; 4],
                }),
            });
        }
        self.image(src, rect);
        if fractional {
            self.commands.push(Command::Pop);
        }
    }

    pub fn image(&mut self, src: &str, rect: Rect) {
        let resource = self
            .images
            .iter()
            .position(|s| s == src)
            .unwrap_or_else(|| {
                self.images.push(src.to_owned());
                self.images.len() - 1
            });
        self.commands.push(Command::Image { resource, rect });
    }
    /// 把子文档（嵌套浏览上下文）已物化的帧画进替换元素的内容盒（Blink `LayoutEmbeddedContent`
    /// 把子框架的根图层放在内容盒原点，并始终按内容盒裁剪溢出）。子帧坐标按内容盒原点平移；
    /// 祖先有缩放变换时，再按内容盒与子视口之比缩放。子帧的不透明底色只来自它自己的画布背景，
    /// 没有背景的部分透出父文档（子框架默认透明）。
    ///
    /// 字体按字节回查本文档注册表，同一个锁定字体文件沿用本文档的帧内键；本文档没有的字体
    /// 以新键记入 `foreign_fonts`，排版结束后并入注册表，帧仍按「族键 + 摘要」寻址。
    pub(crate) fn embed(
        &mut self,
        child: &crate::subframe::Subframe,
        content: Rect,
        radii: Radii,
        registry: &FontRegistry,
    ) {
        let [vw, vh] = child.frame.viewport;
        if !(vw > 0. && vh > 0.) {
            return;
        }
        let (sx, sy) = (content.width / vw, content.height / vh);
        let map = |r: &Rect| Rect {
            x: content.x + r.x * sx,
            y: content.y + r.y * sy,
            width: r.width * sx,
            height: r.height * sy,
        };
        let map_radii = |r: &Radii| r.map(|[x, y]| [x * sx, y * sy]);
        let fonts: Vec<usize> = child
            .fonts
            .iter()
            .map(|font| {
                let key = match registry.key_of(font) {
                    Some(key) => key.to_owned(),
                    None => match self.foreign_fonts.iter().find(|(_, f)| {
                        f.face_index == font.face_index
                            && (std::sync::Arc::ptr_eq(&f.data, &font.data) || f.data == font.data)
                    }) {
                        Some((key, _)) => key.clone(),
                        None => {
                            let key = format!("\u{1}frame-font-{}", self.foreign_fonts.len());
                            self.foreign_fonts.push((key.clone(), font.clone()));
                            key
                        }
                    },
                };
                self.families
                    .iter()
                    .position(|f| *f == key)
                    .unwrap_or_else(|| {
                        self.families.push(key);
                        self.families.len() - 1
                    })
            })
            .collect();
        self.commands.push(Command::Push {
            opacity: 1.,
            clip: Some(Clip {
                rect: content,
                radii,
            }),
        });
        for command in &child.frame.commands {
            let mapped = match command {
                Command::Push { opacity, clip } => Command::Push {
                    opacity: *opacity,
                    clip: clip.as_ref().map(|c| Clip {
                        rect: map(&c.rect),
                        radii: map_radii(&c.radii),
                    }),
                },
                Command::Pop => Command::Pop,
                Command::Box {
                    rect,
                    radii,
                    widths,
                    color,
                } => Command::Box {
                    rect: map(rect),
                    radii: map_radii(radii),
                    widths: widths.map(|[t, r, b, l]| [t * sy, r * sx, b * sy, l * sx]),
                    color: *color,
                },
                Command::Image { resource, rect } => {
                    let Some(src) = child.frame.images.get(*resource) else {
                        continue;
                    };
                    self.image(src, map(rect));
                    continue;
                }
                Command::GlyphRun {
                    font,
                    font_size,
                    font_weight,
                    color,
                    linear,
                    glyphs,
                } => {
                    let Some(&font) = fonts.get(*font) else {
                        continue;
                    };
                    let [a, b, c, d] = *linear;
                    Command::GlyphRun {
                        font,
                        font_size: *font_size,
                        font_weight: *font_weight,
                        color: *color,
                        linear: [a * sx, b * sy, c * sx, d * sy],
                        glyphs: glyphs
                            .iter()
                            .map(|g| PositionedGlyph {
                                glyph_id: g.glyph_id,
                                x: content.x + g.x * sx,
                                y: content.y + g.y * sy,
                                x_advance: g.x_advance * sx,
                                y_advance: g.y_advance * sy,
                            })
                            .collect(),
                    }
                }
            };
            self.commands.push(mapped);
        }
        self.commands.push(Command::Pop);
    }

    pub fn text(&mut self, runs: &mut PaintRuns, id: NodeId) {
        let Some(indices) = runs.indices.remove(&id) else {
            return;
        };
        let mut vector_end = 0;
        for index in indices {
            let (_, linear, item) = &mut runs.entries[index];
            let Some(item) = item.take() else {
                continue;
            };
            // 线性缩放或翻转时沿用已变换的矩形。普通平移则由 SVG 片段的锚点跟踪。
            if let Some(vector) = runs.decoration_paths.remove(&index) {
                if *linear == IDENTITY {
                    if let Some(count) = vector.render(self, &item, self.dpr) {
                        vector_end = index + count;
                    }
                }
            }
            if index < vector_end {
                self.legacy.push(item);
                continue;
            }
            match &item {
                DisplayItem::GlyphRun {
                    font_family,
                    font_size,
                    font_weight,
                    color,
                    glyphs,
                    ..
                } => {
                    let font = self
                        .families
                        .iter()
                        .position(|f| f == font_family)
                        .unwrap_or_else(|| {
                            self.families.push(font_family.clone());
                            self.families.len() - 1
                        });
                    let line = runs
                        .visual_lines
                        .partition_point(|range| range.end <= index);
                    if runs
                        .visual_lines
                        .get(line)
                        .is_some_and(|range| range.contains(&index))
                    {
                        runs.emitted.push(EmittedGlyphs {
                            line,
                            visual: index,
                            command: self.commands.len(),
                            legacy: self.legacy.len(),
                            raster: self.rasters.len(),
                        });
                    }
                    #[cfg(all(windows, feature = "windows-skia"))]
                    if let Some(center) = runs.vertical_marks.remove(&index) {
                        self.vertical_marks.push((self.commands.len(), center));
                    }
                    self.commands.push(Command::GlyphRun {
                        font,
                        font_size: *font_size,
                        font_weight: *font_weight,
                        color: *color,
                        linear: *linear,
                        glyphs: glyphs.clone(),
                    });
                }
                DisplayItem::TextDecoration {
                    x,
                    y,
                    width,
                    thickness,
                    color,
                } => {
                    let clip = runs.ink_clips.remove(&index);
                    let edge = |x: f64, clip: bool| {
                        if clip {
                            (x * self.dpr + 0.5).floor() / self.dpr
                        } else {
                            x
                        }
                    };
                    let (left, right) = match clip {
                        Some(InkClip::Segment([a, b])) => (edge(*x, a), edge(*x + *width, b)),
                        Some(InkClip::Leading(offset)) => (*x, edge(*x + offset * linear[0], true)),
                        None => (*x, *x + *width),
                    };
                    if right > left {
                        self.commands.push(Command::Box {
                            rect: Rect {
                                x: left,
                                // 实线矩形的 y 对齐独立于文字基线。不能把上标或
                                // vertical-align 产生的分数偏移继续带入装饰线。
                                y: if *linear == IDENTITY {
                                    (*y + 0.5).floor()
                                } else {
                                    *y
                                },
                                width: right - left,
                                height: *thickness,
                            },
                            radii: [[0.; 2]; 4],
                            widths: None,
                            color: *color,
                        });
                    }
                    if matches!(clip, Some(InkClip::Leading(_))) {
                        // 裁剪前的零宽占位仅用于追踪变换和盒位移，不向兼容显示列表输出。
                        continue;
                    }
                }
                _ => unreachable!("仅文字和装饰线在排版时记录"),
            }
            self.legacy.push(item);
        }
    }
    pub fn frame(
        mut self,
        viewport: [f64; 2],
        dpr: f64,
        registry: &FontRegistry,
    ) -> Result<Frame, String> {
        let mode = self.mode;
        // 延迟栅格资源插入命令之前，按显式登记的槽位测量单字形着重号。
        #[cfg(all(windows, feature = "windows-skia"))]
        if matches!(mode, RasterMode::Windows) && !self.vertical_marks.is_empty() {
            windows_marks::align(&mut self, registry)?;
        }
        self.materialize(dpr, viewport, mode)?;
        // 单独合成的滚动内容没有可靠的 RGB 底色。用现有透明组明确表达隔离，
        // 即使组的不透明度为 1，也不能在其内部预混 LCD 子像素颜色。
        #[cfg(all(windows, feature = "windows-skia"))]
        if matches!(mode, RasterMode::Windows) && self.isolate_scroll {
            // 画布的不透明底色在滚动合成层背后。前景先绘到透明层，再与底色合成；
            // 半像素边框与文字的覆盖率都需要经历这一轮预乘颜色舍入。
            let backdrop = matches!(self.commands.first(),Some(Command::Box {
                rect,color:[_,_,_,255],widths:None,radii,
            }) if rect.x==0. && rect.y==0. && rect.width>=viewport[0]
                && rect.height>=viewport[1] && *radii==[[0.;2];4]);
            self.commands.insert(
                usize::from(backdrop),
                Command::Push {
                    opacity: 1.,
                    clip: None,
                },
            );
            self.commands.push(Command::Pop);
        }
        let fonts = self
            .families
            .into_iter()
            .map(|family| {
                let font = registry
                    .get(&family)
                    .ok_or_else(|| format!("字体未注册 {family}"))?;
                Ok::<_, String>(FontKey {
                    family,
                    face_index: font.face_index,
                    sha256: FontKey::digest(font),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Frame {
            schema: SCHEMA.into(),
            viewport,
            dpr,
            fonts,
            images: self.images,
            commands: self.commands,
        })
    }
}

/// 区分常规装饰片段与首像素的部分遮挡，剪裁在最终设备坐标中进行。
pub(crate) enum InkClip {
    Segment([bool; 2]),
    Leading(f64),
}

/// 以文本节点为单位索引，匿名块位移只影响块内的字形。试排可以按检查点撤回。
#[derive(Default)]
pub(crate) struct PaintRuns {
    #[cfg(all(windows, feature = "windows-skia"))]
    vertical_marks: BTreeMap<usize, [f64; 2]>,
    ink_clips: BTreeMap<usize, InkClip>,
    decoration_paths: BTreeMap<usize, crate::layout::decoration_paint::Vector>,
    /// 横排字形段及其前后装饰。显式登记，避免将竖排和纵中横误当成普通横排。
    horizontal: Vec<(std::ops::Range<usize>, f64)>,
    /// 竖排各字形段的首字形相对整列起点的偏移。与横排基线独立，保留侧转文字的局部位置。
    vertical: BTreeMap<usize, f64>,
    visual_lines: Vec<std::ops::Range<usize>>,
    emitted: Vec<EmittedGlyphs>,
    entries: Vec<(NodeId, Linear, Option<DisplayItem>)>,
    indices: BTreeMap<NodeId, Vec<usize>>,
}
/// 排版时的视觉顺序和两套输出中对应的槽位。不能跨越绘制层、延迟图片或行边界。
struct EmittedGlyphs {
    line: usize,
    visual: usize,
    command: usize,
    legacy: usize,
    raster: usize,
}

impl PaintRuns {
    #[cfg(all(windows, feature = "windows-skia"))]
    pub(crate) fn register_vertical_mark(&mut self, center: [f64; 2]) {
        self.vertical_marks.insert(self.entries.len(), center);
    }

    pub fn record_ink_clip(&mut self, index: usize, clip: InkClip) {
        self.ink_clips.insert(index, clip);
    }
    pub fn register_decoration(
        &mut self,
        index: usize,
        path: crate::layout::decoration_paint::Vector,
    ) {
        self.decoration_paths.insert(index, path);
    }
    pub fn record_visual_line(&mut self, start: usize) {
        if self.len() > start + 1 {
            self.visual_lines.push(start..self.len());
        }
    }

    /// DOM 按逻辑顺序访问不同颜色的行内元素，但同一行相邻文字的交叠
    /// 必须遵循 UAX #9 重排后的先后顺序，否则连接字形会被邻字反向覆盖。
    pub fn restore_visual_order(&self, scene: &mut Scene) {
        for group in self.emitted.chunk_by(|a, b| {
            a.line == b.line
                && a.command + 1 == b.command
                && a.legacy + 1 == b.legacy
                && a.raster == b.raster
        }) {
            if group.is_sorted_by_key(|e| e.visual) {
                continue;
            }
            let mut order: Vec<usize> = (0..group.len()).collect();
            order.sort_unstable_by_key(|&i| group[i].visual);
            let mut dest = vec![0; group.len()];
            for (to, from) in order.into_iter().enumerate() {
                dest[from] = to;
            }
            for i in 0..group.len() {
                while dest[i] != i {
                    let j = dest[i];
                    scene.commands.swap(group[i].command, group[j].command);
                    scene.legacy.swap(group[i].legacy, group[j].legacy);
                    dest.swap(i, j);
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn push(&mut self, (owner, item): (NodeId, DisplayItem)) {
        self.push_linear(owner, IDENTITY, item);
    }
    pub fn push_linear(&mut self, owner: NodeId, linear: Linear, item: DisplayItem) {
        self.indices
            .entry(owner)
            .or_default()
            .push(self.entries.len());
        self.entries.push((owner, linear, Some(item)));
    }
    /// 中间的弹性项目重排时保留后续项目及其索引，避免撤销兄弟节点的绘制命令。
    pub fn discard(&mut self, range: std::ops::Range<usize>) {
        for (_, _, item) in &mut self.entries[range] {
            *item = None;
        }
    }
    /// 着重号的字形距正文基线有独立的偏移，实际绘制时必须共用行内片段的原点。
    pub fn record_mark(&mut self, start: usize, origin: f64) {
        if let Some(DisplayItem::GlyphRun { baseline_y, .. }) = &self.entries[start].2 {
            self.record_horizontal(start, baseline_y - origin);
        }
    }

    pub fn record_horizontal(&mut self, start: usize, local_baseline: f64) {
        if start < self.entries.len() {
            self.horizontal
                .push((start..self.entries.len(), local_baseline));
        }
    }

    /// 记录整列的物理起笔位置。此时正交父块的外边距可能尚未折叠完。
    pub fn record_vertical_column(&mut self, start: usize, top: f64) {
        for index in start..self.entries.len() {
            let (_, linear, item) = &self.entries[index];
            if let Some(DisplayItem::GlyphRun { glyphs, .. }) = item {
                // 纵中横采用自身横排盒的基线，不随直立和侧转文字重复校正。
                if linear[1] == 0.0 && glyphs.iter().all(|g| g.y_advance == 0.0) {
                    continue;
                }
                if let Some(first) = glyphs.first() {
                    // 先排的内层行盒（例如 ruby 基文）拥有自己的起点，外列不能再次吸附。
                    self.vertical.entry(index).or_insert(first.y - top);
                }
            }
        }
    }

    /// 先完成折叠、弹性布局及分栏平移，再在 CSS 像素上对齐基线。
    /// 整段只平移一次，保留基字与附标、装饰线的相对位置，不动 L1 几何。
    pub fn snap_line_origins(&mut self) {
        // 与 Blink ComputePhysicalBoxGeometry 一致，横竖排都只对齐物理 y 轴上的行框原点。
        // 先还原最终列顶再平移整段，不单独吸附每个字形，也不改变选择范围的几何。
        for (index, local_y) in std::mem::take(&mut self.vertical) {
            let Some(DisplayItem::GlyphRun { glyphs, .. }) = &mut self.entries[index].2 else {
                continue;
            };
            // 平移后消去局部字形偏移，先回到行框的 1/64 px 网格，避免半像素因相消误差翻转。
            let top = crate::text::snap_layout_unit(glyphs[0].y - local_y);
            let dy = (top + 0.5).floor() - top;
            for g in glyphs {
                g.y += dy;
            }
        }
        for (range, local_baseline) in std::mem::take(&mut self.horizontal) {
            let Some(y) = self.entries[range.clone()].iter().find_map(|(_, _, item)| {
                if let Some(DisplayItem::GlyphRun { baseline_y, .. }) = item {
                    Some(*baseline_y)
                } else {
                    None
                }
            }) else {
                continue;
            };
            // 只对齐行框绘制原点。上下标、vertical-align 及混排行内盒
            // 引入的相对偏移仍是 CSS 小数，最后由绘制器投到设备像素。
            let line_top = y - local_baseline;
            let dy = (line_top + 0.5).floor() - line_top;
            if dy != 0. {
                // 虚线按未对齐的几何中线吸附，不能先移动基线再吸附一次。
                for (_, path) in self.decoration_paths.range_mut(range.clone()) {
                    path.correct_line_origin(dy);
                }
                self.translate_lines(range, 0., dy);
            }
        }
    }

    pub fn truncate(&mut self, n: usize) {
        #[cfg(all(windows, feature = "windows-skia"))]
        if !self.vertical_marks.is_empty() {
            self.vertical_marks.split_off(&n);
        }
        if !self.ink_clips.is_empty() {
            self.ink_clips.split_off(&n);
        }
        if !self.decoration_paths.is_empty() {
            self.decoration_paths.split_off(&n);
        }
        while self.visual_lines.last().is_some_and(|range| range.end > n) {
            self.visual_lines.pop();
        }
        while self
            .horizontal
            .last()
            .is_some_and(|(range, _)| range.end > n)
        {
            self.horizontal.pop();
        }
        if !self.vertical.is_empty() {
            self.vertical.split_off(&n);
        }
        for (id, _, _) in self.entries.drain(n..).rev() {
            let indices = self.indices.get_mut(&id).expect("试排记录存在");
            indices.pop();
            if indices.is_empty() {
                self.indices.remove(&id);
            }
        }
    }
    /// 行盒布局时记录的连续绘制区间，保留 run 内的字距、缩放和字形朝向。
    pub(crate) fn translate_lines(&mut self, range: std::ops::Range<usize>, dx: f64, dy: f64) {
        for (_, _, item) in &mut self.entries[range] {
            match item {
                Some(DisplayItem::GlyphRun {
                    baseline_y, glyphs, ..
                }) => {
                    *baseline_y += dy;
                    for g in glyphs {
                        g.x += dx;
                        g.y += dy;
                    }
                }
                Some(DisplayItem::TextDecoration { x, y, .. }) => {
                    *x += dx;
                    *y += dy;
                }
                _ => {}
            }
        }
    }
    pub fn transform(&mut self, id: NodeId, sx: f64, sy: f64, tx: f64, ty: f64) {
        let Some(indices) = self.indices.get(&id) else {
            return;
        };
        for &i in indices {
            let (_, linear, item) = &mut self.entries[i];
            let Some(item) = item.as_mut() else {
                continue;
            };
            let [a, b, c, d] = *linear;
            *linear = [a * sx, b * sy, c * sx, d * sy];
            match item {
                DisplayItem::GlyphRun {
                    baseline_y, glyphs, ..
                } => {
                    *baseline_y = *baseline_y * sy + ty;
                    for g in glyphs {
                        g.x = g.x * sx + tx;
                        g.y = g.y * sy + ty;
                        g.x_advance *= sx;
                        g.y_advance *= sy;
                    }
                }
                DisplayItem::TextDecoration {
                    x,
                    y,
                    width,
                    thickness,
                    ..
                } => {
                    *x = *x * sx + tx;
                    *y = *y * sy + ty;
                    *width *= sx;
                    *thickness *= sy.abs();
                }
                _ => unreachable!("仅文字和装饰线在排版时记录"),
            }
        }
    }
}

#[cfg(test)]
mod ink_tests {
    use super::*;

    #[cfg(all(windows, feature = "windows-skia"))]
    #[test]
    fn scroll_layer_preserves_the_opaque_canvas_behind_it() {
        for (alpha, width, outside) in [(255, 40., true), (255, 39., false), (120, 40., false)] {
            let mut scene = Scene::new(1.5, RasterMode::Windows);
            scene.isolate_scroll = true;
            scene.box_item(
                Rect {
                    x: 0.,
                    y: 0.,
                    width,
                    height: 30.,
                },
                [[0.; 2]; 4],
                None,
                [9, 28, 47, alpha],
            );
            scene.box_item(
                Rect {
                    x: 3.,
                    y: 2.,
                    width: 14.,
                    height: 17.,
                },
                [[0.; 2]; 4],
                None,
                [99, 99, 99, 255],
            );
            let frame = scene.frame([40., 30.], 1.5, &FontRegistry::new()).unwrap();
            assert!(matches!(
                frame.commands[usize::from(outside)],
                Command::Push {
                    opacity: 1.,
                    clip: None
                }
            ));
            assert!(matches!(frame.commands.last(), Some(Command::Pop)));
        }
    }

    #[test]
    fn clipping_ink_uses_final_origin() {
        let mut runs = PaintRuns::default();
        let mut scene = Scene::new(2., RasterMode::Portable);
        runs.record_ink_clip(0, InkClip::Leading(-1. / 64.));
        runs.push((
            0,
            DisplayItem::TextDecoration {
                x: 0.,
                y: 10.,
                width: 0.,
                thickness: 1.,
                color: [0, 0, 0, 255],
            },
        ));
        // 模拟弹性布局中的最终平移。遮挡区的左界投到 20，而线起点在 19.96875。
        runs.translate_lines(0..1, 20. - 2. / 64., 4.);
        scene.text(&mut runs, 0);
        assert!(scene.legacy.is_empty());
        let [Command::Box { rect, .. }] = scene.commands.as_slice() else {
            panic!("应保留裁剪处的首像素")
        };
        assert_eq!((rect.x, rect.y, rect.width), (19.96875, 14., 2. / 64.));
    }
}
