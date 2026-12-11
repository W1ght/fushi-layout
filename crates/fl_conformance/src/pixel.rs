//! L2 像素比对（字形边缘掩码 + 非边缘零差异）与 L3 规范自测（逐像素完全相等）。
//!
//! 标准见 `docs/conformance.md`：
//! - **L2**：从 L1 布局树的字素簇矩形（按 `device_pixel_ratio` 换算为物理像素）与参考图里的
//!   颜色跳变生成字形边缘掩码；掩码外（背景、边框、字形纯色内部、空白区）要求像素零差异；
//!   掩码内只放行「抗锯齿能解释」的差异（判据见 [`aa_explains`]），颜色错误、缺字、
//!   装饰线错误即使整条落在掩码里也判失败。
//! - **L3**：WPT reftest（同一引擎渲染测试页与参考页），要求全部像素完全相等。
//!
//! L2 的容差只有下面三个常量，是唯一来源，不开放命令行覆盖；取值已于 2026-12-11 由 W1ght 裁定
//! （见 `docs/conformance.md`「L2 像素比对」），之后的任何修改仍按 GOVERNANCE.md 的容差变更流程。

use std::fs::{self, File};
use std::io::{BufWriter, Cursor};
use std::path::{Component, Path};

use fl_tree::{BoxNode, DumpMeta, LayoutDump, Rect};
use serde::Serialize;

/// L2 抗锯齿邻域半径（物理像素，切比雪夫距离）。
///
/// 依据：L1 已保证两端字素簇位置差 ≤ 1/64 CSS px，同一轮廓在两种光栅器下的差异只来自
/// 单像素内的覆盖率计算（解析面积 / 多重采样 / 字形图集采样），影响范围不超过轮廓所在像素
/// 及其相邻 1 像素。参考图里 3×3 邻域只有一种颜色的像素不可能是抗锯齿过渡带，必须零差异。
pub const L2_AA_RADIUS: u32 = 1;

/// L2 掩码内同一像素两端「覆盖率」之差的上限（0–1）。
///
/// 依据：轮廓位置一致时，两种正确的光栅器对同一像素算出的覆盖率只差采样误差与文字
/// gamma / 对比度校正，不会让一个像素从全覆盖变成全空（差 1）；差超过 1/2 意味着墨迹
/// 实际移动或缺失了半个像素以上，属于真实错误（缺字、缺装饰线、笔画错位）。
pub const L2_MAX_COVERAGE_DELTA: f64 = 0.5;

/// L2 掩码内「像素落在两色混合线段上」的每通道量化容差（0–255 级）。
///
/// 依据：两端各自把 `α·fg + (1-α)·bg` 舍入到 8 位（含预乘 alpha 的往返），每端最多 ±1 级。
pub const L2_BLEND_QUANT_TOLERANCE: f64 = 2.0;

/// 行优先 RGBA8 像素图像。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// 长度为 `width * height * 4`。
    pub data: Vec<u8>,
}

/// 像素比对结果摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PixelDiffReport {
    /// `"l2-edge-mask"` 或 `"l3-exact"`。
    pub mode: &'static str,
    pub width: u32,
    pub height: u32,
    pub total_pixels: u64,
    /// 处于字形边缘掩码内的像素总数（L3 为 0）。
    pub masked_pixels: u64,
    /// 掩码内存在差异、且被判定为抗锯齿可解释的像素数（L3 为 0）。
    pub masked_diff_pixels: u64,
    /// 判失败的像素数：掩码外任何差异 + 掩码内抗锯齿解释不了的差异（必须为 0 才通过）。
    pub failed_pixels: u64,
    /// 所有失败像素中单通道最大绝对差值（0–255）。
    pub max_failed_channel_delta: u8,
    pub passed: bool,
}

/// L2 掩码构造结果：区分「字素簇候选区」与「最终字形边缘掩码」，便于输出调试掩码图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeMask {
    pub width: u32,
    pub height: u32,
    pub in_cluster: Vec<bool>,
    pub edge: Vec<bool>,
}

impl RgbaImage {
    /// 从原始 RGBA8 缓冲区构造图像并校验长度。
    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Result<RgbaImage, String> {
        if width == 0 || height == 0 {
            return Err(format!("图像尺寸非法：{width}x{height}"));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| format!("图像尺寸溢出：{width}x{height}"))?;
        if data.len() != expected {
            return Err(format!(
                "RGBA 字节长度不符：期望 {expected}，实际 {}",
                data.len()
            ));
        }
        Ok(RgbaImage {
            width,
            height,
            data,
        })
    }

    /// 从 PNG 文件读取并统一解码为 RGBA8。
    pub fn read_png(path: &Path) -> Result<RgbaImage, String> {
        let bytes = fs::read(path).map_err(|e| format!("读不到 PNG {}：{e}", path.display()))?;
        Self::from_png_bytes(&bytes).map_err(|e| format!("PNG {} 解码失败：{e}", path.display()))
    }

    /// 从 PNG 字节流解码为 RGBA8。
    pub fn from_png_bytes(bytes: &[u8]) -> Result<RgbaImage, String> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder
            .read_info()
            .map_err(|e| format!("无法读取 PNG 头：{e}"))?;
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader
            .next_frame(&mut buf)
            .map_err(|e| format!("无法解码 PNG 帧：{e}"))?;
        let src = &buf[..info.buffer_size()];
        let pixel_count = (info.width as usize)
            .checked_mul(info.height as usize)
            .ok_or_else(|| format!("PNG 尺寸溢出：{}x{}", info.width, info.height))?;

        let rgba = match info.color_type {
            png::ColorType::Rgba => src.to_vec(),
            png::ColorType::Rgb => {
                let mut out = Vec::with_capacity(pixel_count * 4);
                for chunk in src.chunks_exact(3) {
                    out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
                }
                out
            }
            png::ColorType::Grayscale => {
                let mut out = Vec::with_capacity(pixel_count * 4);
                for &g in src {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
            png::ColorType::GrayscaleAlpha => {
                let mut out = Vec::with_capacity(pixel_count * 4);
                for chunk in src.chunks_exact(2) {
                    out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
                }
                out
            }
            other => return Err(format!("不支持的 PNG 色彩类型：{other:?}")),
        };

        Self::from_rgba(info.width, info.height, rgba)
    }

    /// 编码为 RGBA8 PNG 字节流。
    pub fn to_png_bytes(&self) -> Result<Vec<u8>, String> {
        let mut out: Vec<u8> = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| format!("写入 PNG 头失败：{e}"))?;
            writer
                .write_image_data(&self.data)
                .map_err(|e| format!("写入 PNG 数据失败：{e}"))?;
        }
        Ok(out)
    }

    /// 将图像写入 PNG 文件（自动创建父目录）。
    pub fn write_png(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        let file =
            File::create(path).map_err(|e| format!("创建 PNG {} 失败：{e}", path.display()))?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("写入 PNG 头失败：{e}"))?;
        writer
            .write_image_data(&self.data)
            .map_err(|e| format!("写入 PNG 数据失败：{e}"))
    }

    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        ]
    }
}

impl EdgeMask {
    /// 渲染可视化掩码图：黑色 = 非文字区，深灰 = 字素簇平色区（零容差），白色 = 字形边缘掩码区（差异须经抗锯齿判据）。
    pub fn to_debug_image(&self) -> RgbaImage {
        let mut data = Vec::with_capacity(self.edge.len() * 4);
        for (&in_c, &is_e) in self.in_cluster.iter().zip(&self.edge) {
            let rgba = if is_e {
                [255, 255, 255, 255]
            } else if in_c {
                [64, 64, 64, 255]
            } else {
                [0, 0, 0, 255]
            };
            data.extend_from_slice(&rgba);
        }
        RgbaImage {
            width: self.width,
            height: self.height,
            data,
        }
    }
}

/// 从 L1 字素簇矩形与参考图颜色跳变生成 L2 字形边缘掩码。
///
/// 1. 按 `device_pixel_ratio` 把所有字素簇矩形映射到物理像素，向外扩展 [`L2_AA_RADIUS`]
///    （抗锯齿过渡带可以溢出字素簇盒 1 像素）形成候选区 `in_cluster`；
/// 2. 候选区内，参考图在该像素 [`L2_AA_RADIUS`] 邻域里出现两种以上颜色的，记为边缘 `edge`。
///    邻域只有一种颜色的像素（空白、纯色笔画内部）不是边缘，要求零差异。
///
/// 注意：边缘只是「允许抗锯齿差异的候选位置」，不等于放行；≤ 约 4 物理像素的细笔画、
/// 装饰线会整条成为边缘，掩码内的差异仍要经 [`aa_explains`] 判定。
pub fn build_glyph_edge_mask(reference: &RgbaImage, dump: &LayoutDump) -> Result<EdgeMask, String> {
    let dpr = dump.meta.device_pixel_ratio;
    if !dpr.is_finite() || dpr <= 0.0 {
        return Err(format!("L1 转储的 device_pixel_ratio 非法：{dpr}"));
    }

    let w = reference.width;
    let h = reference.height;
    let total = (w as usize) * (h as usize);
    let mut in_cluster = vec![false; total];

    let mut rects: Vec<Rect> = Vec::new();
    collect_cluster_rects(&dump.root, &mut rects);

    let pad = i64::from(L2_AA_RADIUS);
    let max_x = i64::from(w);
    let max_y = i64::from(h);
    for r in rects {
        if !r.x.is_finite()
            || !r.y.is_finite()
            || !r.width.is_finite()
            || !r.height.is_finite()
            || r.width <= 0.0
            || r.height <= 0.0
        {
            continue;
        }
        let x0 = ((r.x * dpr).floor() as i64 - pad).clamp(0, max_x) as u32;
        let y0 = ((r.y * dpr).floor() as i64 - pad).clamp(0, max_y) as u32;
        let x1 = (((r.x + r.width) * dpr).ceil() as i64 + pad).clamp(0, max_x) as u32;
        let y1 = (((r.y + r.height) * dpr).ceil() as i64 + pad).clamp(0, max_y) as u32;
        for y in y0..y1 {
            let row_start = (y as usize) * (w as usize);
            for x in x0..x1 {
                in_cluster[row_start + (x as usize)] = true;
            }
        }
    }

    let mut edge = vec![false; total];
    for y in 0..h {
        let row_start = (y as usize) * (w as usize);
        for x in 0..w {
            let idx = row_start + (x as usize);
            if in_cluster[idx] {
                edge[idx] = neighborhood_colors(reference, x, y).len() >= 2;
            }
        }
    }

    Ok(EdgeMask {
        width: w,
        height: h,
        in_cluster,
        edge,
    })
}

/// L2 像素比对：掩码外零差异，掩码内只放行抗锯齿可解释的差异。
///
/// 先校验两张截图都等于 L1 转储的 `viewport × device_pixel_ratio`（配错转储时掩码会静默错位）。
/// 返回 `(报告, 差异图, 边缘掩码)`：差异图中品红色表示失败像素，青色表示被判为抗锯齿差异而放行的像素。
pub fn compare_l2(
    reference: &RgbaImage,
    actual: &RgbaImage,
    dump: &LayoutDump,
) -> Result<(PixelDiffReport, RgbaImage, EdgeMask), String> {
    ensure_same_dimensions(reference, actual)?;
    ensure_size_matches_meta(reference, &dump.meta)?;
    let mask = build_glyph_edge_mask(reference, dump)?;
    let (report, diff_img) = diff_with_mask(reference, actual, Some(&mask), "l2-edge-mask");
    Ok((report, diff_img, mask))
}

/// L3 像素比对（WPT reftest）：全部像素要求完全相等。
pub fn compare_l3_exact(
    reference: &RgbaImage,
    actual: &RgbaImage,
) -> Result<(PixelDiffReport, RgbaImage), String> {
    ensure_same_dimensions(reference, actual)?;
    Ok(diff_with_mask(reference, actual, None, "l3-exact"))
}

/// 校验截图物理尺寸等于 `viewport × device_pixel_ratio`。
///
/// 乘积非整数时（如 361 × 1.5）截图可能向下或向上取整，两者都接受；其余一律报错。
pub fn ensure_size_matches_meta(img: &RgbaImage, meta: &DumpMeta) -> Result<(), String> {
    let dpr = meta.device_pixel_ratio;
    if !dpr.is_finite() || dpr <= 0.0 {
        return Err(format!("L1 转储的 device_pixel_ratio 非法：{dpr}"));
    }
    let fits = |px: u32, css: f64| -> bool {
        let phys = css * dpr;
        phys.is_finite() && (f64::from(px) == phys.floor() || f64::from(px) == phys.ceil())
    };
    if fits(img.width, meta.viewport.width) && fits(img.height, meta.viewport.height) {
        return Ok(());
    }
    Err(format!(
        "截图尺寸 {}x{} 与 L1 转储（{} / {}）的 viewport {}x{} × device_pixel_ratio {} 不符：截图与转储配错了？",
        img.width,
        img.height,
        meta.case_id,
        meta.variant,
        meta.viewport.width,
        meta.viewport.height,
        dpr
    ))
}

/// 校验截图路径符合 `extract.mjs` 的输出约定 `…/<case_id 去掉 .html>/<variant>.png`，
/// 即截图与 L1 转储是同一用例、同一矩阵组合。被测端截图须按同一约定输出。
pub fn ensure_png_path_matches_case(png: &Path, meta: &DumpMeta) -> Result<(), String> {
    let case_stem = meta.case_id.strip_suffix(".html").unwrap_or(&meta.case_id);
    let mut expected: Vec<String> = case_stem
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    expected.push(format!("{}.png", meta.variant));

    let actual: Vec<String> = png
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if actual.len() >= expected.len() && actual[actual.len() - expected.len()..] == expected[..] {
        return Ok(());
    }
    Err(format!(
        "截图 {} 与 L1 转储的用例不符：应以 {} 结尾（case_id {}，variant {}）",
        png.display(),
        expected.join("/"),
        meta.case_id,
        meta.variant
    ))
}

fn ensure_same_dimensions(reference: &RgbaImage, actual: &RgbaImage) -> Result<(), String> {
    if reference.width != actual.width || reference.height != actual.height {
        return Err(format!(
            "截图尺寸不一致：参考 {}x{}，被测 {}x{}",
            reference.width, reference.height, actual.width, actual.height
        ));
    }
    Ok(())
}

/// 参考图中 `(x, y)` 的 [`L2_AA_RADIUS`] 邻域（含自身、裁到图内）出现过的不同颜色。
fn neighborhood_colors(img: &RgbaImage, x: u32, y: u32) -> Vec<[u8; 4]> {
    let x0 = x.saturating_sub(L2_AA_RADIUS);
    let y0 = y.saturating_sub(L2_AA_RADIUS);
    let x1 = (x + L2_AA_RADIUS).min(img.width - 1);
    let y1 = (y + L2_AA_RADIUS).min(img.height - 1);
    let mut colors: Vec<[u8; 4]> = Vec::new();
    for ny in y0..=y1 {
        for nx in x0..=x1 {
            let c = img.pixel(nx, ny);
            if !colors.contains(&c) {
                colors.push(c);
            }
        }
    }
    colors
}

/// 把像素 `p` 投影到 `c0 → c1` 的混合线段上：返回 `(覆盖率 α ∈ [0,1], 最大通道残差)`。
///
/// `α` 用四个通道（RGBA）的最小二乘求得，再截到 `[0,1]`；残差是 `c0 + α(c1-c0)` 与 `p`
/// 的逐通道最大绝对差。调用方保证 `c0 != c1`。
fn project_on_blend(p: [u8; 4], c0: [u8; 4], c1: [u8; 4]) -> (f64, f64) {
    let mut num = 0.0;
    let mut den = 0.0;
    for ch in 0..4 {
        let d = f64::from(c1[ch]) - f64::from(c0[ch]);
        num += (f64::from(p[ch]) - f64::from(c0[ch])) * d;
        den += d * d;
    }
    let alpha = (num / den).clamp(0.0, 1.0);
    let mut residual: f64 = 0.0;
    for ch in 0..4 {
        let blended = f64::from(c0[ch]) + alpha * (f64::from(c1[ch]) - f64::from(c0[ch]));
        residual = residual.max((blended - f64::from(p[ch])).abs());
    }
    (alpha, residual)
}

/// L2 掩码内的判据：被测像素 `a` 相对参考像素 `r` 的差异能否由抗锯齿解释。
///
/// 抗锯齿像素的物理模型是 `α·fg + (1-α)·bg`：两端光栅器对同一轮廓只会算出不同的覆盖率 `α`，
/// 而 `fg` / `bg` 是同一位置附近实际画出的颜色。Chromium（Skia）与 Flutter（Impeller）默认都在
/// sRGB 编码空间里合成，文字 gamma / 对比度校正作用在覆盖率上，所以四个通道共用一个 `α`，
/// 像素严格落在 8 位空间里 `fg → bg` 的直线段上。据此，放行当且仅当存在参考图邻域
/// （[`L2_AA_RADIUS`]）里出现过的两种不同颜色 `c0`、`c1`，使得：
///
/// 1. `r` 与 `a` 都落在 `c0 → c1` 线段上（逐通道残差 ≤ [`L2_BLEND_QUANT_TOLERANCE`]）——
///    抓颜色错误：黑笔画画成红色时，红色不是黑白任何比例的混合；
/// 2. 两者覆盖率之差 `|α_a - α_r|` ≤ [`L2_MAX_COVERAGE_DELTA`]——抓缺字、缺装饰线：
///    参考端全覆盖（α=1）的像素在被测端变成全空（α=0），不是抗锯齿差异。
///
/// 参考像素若是三种以上颜色的混合（多色交界），没有一对颜色能解释它，只能完全相等才通过：
/// 宁可误红，不可误绿。若将来某一端改在线性空间合成，彩色前景 / 背景的过渡像素会偏离直线段
/// 而被判红，届时应按 GOVERNANCE.md 的流程调整判据，而不是放宽容差。
fn aa_explains(colors: &[[u8; 4]], r: [u8; 4], a: [u8; 4]) -> bool {
    for (i, &c0) in colors.iter().enumerate() {
        for &c1 in &colors[i + 1..] {
            let (alpha_r, res_r) = project_on_blend(r, c0, c1);
            if res_r > L2_BLEND_QUANT_TOLERANCE {
                continue;
            }
            let (alpha_a, res_a) = project_on_blend(a, c0, c1);
            if res_a <= L2_BLEND_QUANT_TOLERANCE
                && (alpha_a - alpha_r).abs() <= L2_MAX_COVERAGE_DELTA
            {
                return true;
            }
        }
    }
    false
}

fn diff_with_mask(
    reference: &RgbaImage,
    actual: &RgbaImage,
    mask: Option<&EdgeMask>,
    mode: &'static str,
) -> (PixelDiffReport, RgbaImage) {
    let pixel_count = (reference.width as usize) * (reference.height as usize);
    let width = reference.width as usize;
    let mut diff_data = Vec::with_capacity(pixel_count * 4);
    let mut masked_pixels: u64 = 0;
    let mut masked_diff_pixels: u64 = 0;
    let mut failed_pixels: u64 = 0;
    let mut max_failed_channel_delta: u8 = 0;

    for i in 0..pixel_count {
        let base = i * 4;
        let r = [
            reference.data[base],
            reference.data[base + 1],
            reference.data[base + 2],
            reference.data[base + 3],
        ];
        let a = [
            actual.data[base],
            actual.data[base + 1],
            actual.data[base + 2],
            actual.data[base + 3],
        ];
        let is_masked = mask.is_some_and(|m| m.edge[i]);
        if is_masked {
            masked_pixels += 1;
        }

        if r == a {
            // 淡化原图作为背景上下文，便于在 issue 里直接定位差异位置。
            diff_data.extend_from_slice(&[
                dim_channel(r[0]),
                dim_channel(r[1]),
                dim_channel(r[2]),
                255,
            ]);
            continue;
        }

        let explained = is_masked && {
            let (x, y) = ((i % width) as u32, (i / width) as u32);
            aa_explains(&neighborhood_colors(reference, x, y), r, a)
        };
        if explained {
            masked_diff_pixels += 1;
            // 青色标出被判为抗锯齿差异而放行的像素。
            diff_data.extend_from_slice(&[56, 189, 248, 255]);
        } else {
            failed_pixels += 1;
            let delta = r[0]
                .abs_diff(a[0])
                .max(r[1].abs_diff(a[1]))
                .max(r[2].abs_diff(a[2]))
                .max(r[3].abs_diff(a[3]));
            max_failed_channel_delta = max_failed_channel_delta.max(delta);
            // 品红色标出失败像素。
            diff_data.extend_from_slice(&[255, 0, 85, 255]);
        }
    }

    let report = PixelDiffReport {
        mode,
        width: reference.width,
        height: reference.height,
        total_pixels: pixel_count as u64,
        masked_pixels,
        masked_diff_pixels,
        failed_pixels,
        max_failed_channel_delta,
        passed: failed_pixels == 0,
    };
    let diff_img = RgbaImage {
        width: reference.width,
        height: reference.height,
        data: diff_data,
    };
    (report, diff_img)
}

#[inline]
fn dim_channel(c: u8) -> u8 {
    // 朝浅灰混合以保留画面结构，同时突出红/青差异标记。
    ((u16::from(c) * 3 + 255 * 5) / 8) as u8
}

fn collect_cluster_rects(node: &BoxNode, out: &mut Vec<Rect>) {
    for text in &node.texts {
        for cluster in &text.clusters {
            out.extend_from_slice(&cluster.rects);
        }
    }
    for child in &node.children {
        collect_cluster_rects(child, out);
    }
}
