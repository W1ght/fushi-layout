//! fushi-layout 排版核心，提供几何转储、兼容显示列表和版本化绘制帧。
//!
//! 流水线对齐 `docs/architecture.md`：
//! `HTML5 解析 (html5ever) → 样式级联与自定义属性 → 锁定字体加载与度量 → ICU4X 切分 / Bidi / HarfBuzz 整形 → 块与行内排版 → 显示列表 + L1 布局树 (fl-tree/1)`。

pub mod case_map;
pub mod css_math;
pub mod data_url;
pub mod display_list;
pub mod dom;
mod export;
pub mod fonts;
pub mod fragments;
pub mod frame;
pub mod glyph_metrics;
mod grapheme;
mod greek_upper_data;
pub mod hyphenation;
pub mod images;
mod incb_data;
mod inline_svg;
pub mod layout;
mod page_margins;
pub mod paged;
pub mod pipeline;
mod rotated_surface;
pub mod ruby;
pub mod style;
pub mod text;
pub mod vertical_orientation;
#[cfg(all(windows, feature = "windows-skia"))]
mod windows_face;
pub mod woff;

use std::fs;
use std::path::{Path, PathBuf};

use layout::LayoutOutput;
use style::MatrixInjection;

/// 单次渲染的矩阵视口参数。
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub case_id: String,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub device_pixel_ratio: f64,
    pub font_size_px: f64,
    pub line_height: String,
    /// 矩阵基准字号 / 行高的注入方式（必须与生成参考答案的提取器一致）。
    pub matrix_injection: MatrixInjection,
    /// `hyphens: auto` 用的断字词典目录（Chromium `hyphen-data` 格式 `hyph-<locale>.hyb`）；
    /// `None` 时不做自动断字（等同参考端没有词典的环境）。
    pub hyphen_data_dir: Option<PathBuf>,
}

impl RenderOptions {
    /// 保留默认横排、浅色、原始缩放的调用方式。
    pub fn variant_id(&self) -> String {
        pipeline::Axes::default().id(self)
    }
}

/// 渲染 HTML 字符串，返回显示列表与 `fl-tree/1` 布局转储。
pub fn render_html(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
) -> Result<LayoutOutput, String> {
    pipeline::render(html, base_dir, opts, &pipeline::Axes::default()).map(|(output, _)| output)
}

/// 原生分页渲染：返回与 [`render_html`] 相同格式的显示列表与布局树，外加各页的页盒与页面区域。
///
/// **新增 API，需 Maintainer 评审**（docs/pagination.md「页盒（分页上下文）」）。以加法方式新增，
/// 不改动 [`RenderOptions`]：其视口尺寸在这里是 `@page { size: auto }` 时的页盒尺寸，
/// `@page` 的 `size` 与 `margin` 决定页盒与页面区域，排版视口是页面区域。
pub fn render_html_paged(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
    page: &paged::PageOptions,
) -> Result<paged::PagedOutput, String> {
    pipeline::render_paged(html, base_dir, opts, &pipeline::Axes::default(), page)
}

/// 从本地 HTML 文件渲染。
pub fn render_file(html_path: &Path, opts: &RenderOptions) -> Result<LayoutOutput, String> {
    let html = fs::read_to_string(html_path)
        .map_err(|e| format!("读不到 HTML 文件 {}：{e}", html_path.display()))?;
    let base_dir = html_path.parent().unwrap_or_else(|| Path::new("."));
    render_html(&html, base_dir, opts)
}
