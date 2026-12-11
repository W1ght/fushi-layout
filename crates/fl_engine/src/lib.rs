//! fushi-layout 排版核心起步原型。
//!
//! 流水线对齐 `docs/architecture.md`：
//! `HTML5 解析 (html5ever) → 样式级联与自定义属性 → 锁定字体加载与度量 → ICU4X 切分 / Bidi / HarfBuzz 整形 → 块与行内排版 → 显示列表 + L1 布局树 (fl-tree/1)`。

pub mod display_list;
pub mod dom;
pub mod fonts;
pub mod layout;
pub mod ruby;
pub mod style;
pub mod text;

use std::fs;
use std::path::Path;

use crate::dom::DomTree;
use crate::fonts::FontRegistry;
use crate::layout::{layout_document, LayoutConfig, LayoutOutput};
use crate::style::load_document_styles;

/// 单次渲染的矩阵视口参数。
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub case_id: String,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub device_pixel_ratio: f64,
    pub font_size_px: f64,
    pub line_height: String,
}

impl RenderOptions {
    pub fn variant_id(&self) -> String {
        format!(
            "w{}-h{}-dpr{}-f{}-lh{}",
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
    let dom = DomTree::parse(html);
    let mut font_registry = FontRegistry::new();
    let style_engine = load_document_styles(
        &dom,
        base_dir,
        opts.font_size_px,
        &opts.line_height,
        &mut font_registry,
    )?;
    let styles = style_engine.compute_tree(&dom, opts.font_size_px, &opts.line_height);
    let cfg = LayoutConfig {
        case_id: opts.case_id.clone(),
        variant: opts.variant_id(),
        viewport_width: opts.viewport_width,
        viewport_height: opts.viewport_height,
        device_pixel_ratio: opts.device_pixel_ratio,
    };
    layout_document(&dom, &styles, &font_registry, &cfg)
}

/// 从本地 HTML 文件渲染。
pub fn render_file(html_path: &Path, opts: &RenderOptions) -> Result<LayoutOutput, String> {
    let html = fs::read_to_string(html_path)
        .map_err(|e| format!("读不到 HTML 文件 {}：{e}", html_path.display()))?;
    let base_dir = html_path.parent().unwrap_or_else(|| Path::new("."));
    render_html(&html, base_dir, opts)
}
