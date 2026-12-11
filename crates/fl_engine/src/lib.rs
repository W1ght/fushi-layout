//! fushi-layout 排版核心起步原型。
//!
//! 流水线对齐 `docs/architecture.md`：
//! `HTML5 解析 (html5ever) → 样式级联与自定义属性 → 锁定字体加载与度量 → ICU4X 切分 / Bidi / HarfBuzz 整形 → 块与行内排版 → 显示列表 + L1 布局树 (fl-tree/1)`。

pub mod css_math;
pub mod data_url;
pub mod display_list;
pub mod dom;
pub mod fonts;
pub mod hyphenation;
pub mod layout;
pub mod ruby;
pub mod style;
pub mod text;
pub mod vertical_orientation;
pub mod woff;

use std::fs;
use std::path::{Path, PathBuf};

use crate::dom::DomTree;
use crate::fonts::FontRegistry;
use crate::hyphenation::HyphenationRegistry;
use crate::layout::{layout_document, LayoutConfig, LayoutOutput};
use crate::style::{load_document_styles, MatrixInjection};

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
    /// 完整 7 维矩阵组合 id（`fl_tree::DumpMeta::variant` 的约定）。引擎尚未接入横竖排、主题、
    /// UI 缩放三个维度（Issue #2），这三维固定取默认值 `hor` / `light` / `s1`，与参考端不传这三个
    /// 参数时的输出一致。
    pub fn variant_id(&self) -> String {
        format!(
            "w{}-h{}-dpr{}-f{}-lh{}-hor-light-s1",
            self.viewport_width as u32,
            self.viewport_height as u32,
            self.device_pixel_ratio,
            self.font_size_px,
            self.line_height
        )
    }
}

/// 渲染 HTML 字符串，返回显示列表与 `fl-tree/1` 布局转储。
pub fn render_html(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
) -> Result<LayoutOutput, String> {
    let mut dom = DomTree::parse(html);
    let injected_css = opts
        .matrix_injection
        .css(opts.font_size_px, &opts.line_height);
    let adopted_css = match (opts.matrix_injection, injected_css) {
        (MatrixInjection::StyleElement, Some(css)) => {
            // main 版提取器：`document.head.prepend(<style>)`，DOM 与层叠都按真实元素处理。
            dom.prepend_style_to_head(&css).ok_or_else(|| {
                "文档没有 <head>，无法按 style-element 方式注入矩阵样式".to_owned()
            })?;
            None
        }
        (_, css) => css,
    };
    let mut font_registry = FontRegistry::new();
    let style_engine =
        load_document_styles(&dom, base_dir, adopted_css.as_deref(), &mut font_registry)?;
    let styles =
        style_engine.compute_tree_with_viewport(&dom, opts.viewport_width, opts.viewport_height);
    let hyphenation = match &opts.hyphen_data_dir {
        Some(dir) => HyphenationRegistry::from_dir(dir)?,
        None => HyphenationRegistry::empty(),
    };
    let cfg = LayoutConfig {
        case_id: opts.case_id.clone(),
        variant: opts.variant_id(),
        viewport_width: opts.viewport_width,
        viewport_height: opts.viewport_height,
        device_pixel_ratio: opts.device_pixel_ratio,
    };
    layout_document(&dom, &styles, &font_registry, &hyphenation, &cfg)
}

/// 从本地 HTML 文件渲染。
pub fn render_file(html_path: &Path, opts: &RenderOptions) -> Result<LayoutOutput, String> {
    let html = fs::read_to_string(html_path)
        .map_err(|e| format!("读不到 HTML 文件 {}：{e}", html_path.display()))?;
    let base_dir = html_path.parent().unwrap_or_else(|| Path::new("."));
    render_html(&html, base_dir, opts)
}
