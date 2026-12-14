//! 库与命令行共用渲染入口。绘制时保留这一帧整形用的字体，避免按文件名重新猜测。
use crate::dom::ParsedDocument;
use crate::{
    dom::DomTree,
    fonts::FontRegistry,
    frame::{Frame, RasterMode, Scene},
    hyphenation::HyphenationRegistry,
    layout::{layout_scene_paged, LayoutConfig, LayoutOutput},
    paged::{Page, PageOptions, PagedOutput},
    style::{load_document_styles, AdoptedSheet, MatrixInjection},
    RenderOptions,
};
use html5ever::interface::QuirksMode;
use std::path::Path;

#[derive(Debug, PartialEq)]
pub struct Axes<'a> {
    pub writing_mode: &'a str,
    pub theme: &'a str,
    pub scale: f64,
}
impl Default for Axes<'_> {
    fn default() -> Self {
        Self {
            writing_mode: "horizontal-tb",
            theme: "light",
            scale: 1.0,
        }
    }
}

impl Axes<'_> {
    fn short_mode(&self) -> Option<&'static str> {
        match self.writing_mode {
            "horizontal-tb" => Some("hor"),
            "vertical-rl" => Some("vrl"),
            "vertical-lr" => Some("vlr"),
            _ => None,
        }
    }

    pub(crate) fn id(&self, opts: &RenderOptions) -> String {
        format!(
            "w{}-h{}-dpr{}-f{}-lh{}-{}-{}-s{}",
            opts.viewport_width as u32,
            opts.viewport_height as u32,
            opts.device_pixel_ratio,
            opts.font_size_px,
            opts.line_height,
            self.short_mode().expect("已验证书写模式"),
            self.theme,
            self.scale
        )
    }

    // 与 matrix_inject.mjs 同步。缩放只改变注入值，组合编号保留未缩放的字号。
    pub(crate) fn css(&self, size: f64, line_height: &str) -> String {
        let size = (size * self.scale * 1e6).round() / 1e6;
        let [scheme, bg, fg, muted, border, accent] = match self.theme {
            "dark" => [
                "dark", "#121212", "#eaeaea", "#a0a0a0", "#3a3a3a", "#7cb7ff",
            ],
            "sepia" => [
                "light", "#f4ecd8", "#3b2f1e", "#6e5c45", "#d2c2a3", "#7a4b1e",
            ],
            _ => [
                "light", "#ffffff", "#111111", "#595959", "#d0d7de", "#1d4e89",
            ],
        };
        format!(
            r#"@layer {} {{
  :where(html) {{ font-size: {size}px; line-height: {line_height}; }}
  :where(html[data-fl-flow="neutral"]) {{ writing-mode: {}; }}
  :where(:root) {{ color-scheme: {scheme}; --fl-bg: {bg}; --fl-fg: {fg}; --fl-muted: {muted}; --fl-border: {border}; --fl-accent: {accent}; }}
  :where(html:not([data-fl-theme="fixed"]) body) {{ background-color: var(--fl-bg); color: var(--fl-fg); }}
}}"#,
            MatrixInjection::LAYER_NAME,
            self.writing_mode
        )
    }
}

pub fn render(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry), String> {
    render_parsed_dom(DomTree::parse_document(html), base_dir, opts, axes)
}

/// 已经解析好的文档可直接布局，不导出资源表，也无需计算文件摘要。
pub fn render_dom(
    dom: DomTree,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry), String> {
    render_parsed_dom(dom.into(), base_dir, opts, axes)
}

/// 从带文档模式的 DOM 渲染，保留 HTML 解析器判定的兼容性规则。
pub fn render_parsed_dom(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry), String> {
    layout(document, base_dir, opts, axes, RasterMode::Portable).map(|(out, fonts, _)| (out, fonts))
}

/// 在同一份 DOM、字体注册表与排版结果上构造可跨端验证的帧。
pub fn render_frame(
    dom: DomTree,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_parsed_frame(dom.into(), base_dir, opts, axes)
}

/// 生成绘制帧时也走同一套文档模式。
pub fn render_parsed_frame(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_with_mode(document, base_dir, opts, axes, RasterMode::Portable)
}

/// Windows 原生对照专用入口。即使编译时启用 Windows Skia，普通帧仍固定用跨端实现。
#[cfg(all(windows, feature = "windows-skia"))]
pub fn render_parsed_frame_windows(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    render_with_mode(document, base_dir, opts, axes, RasterMode::Windows)
}

fn render_with_mode(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    mode: RasterMode,
) -> Result<(LayoutOutput, FontRegistry, Frame), String> {
    let (out, fonts, scene) = layout(document, base_dir, opts, axes, mode)?;
    let frame = scene.frame(
        [opts.viewport_width, opts.viewport_height],
        opts.device_pixel_ratio,
        &fonts,
    )?;
    Ok((out, fonts, frame))
}

// 与参考端的矩阵输入约定相同。注入前只接受单个正数或长度，不能拼入其它声明。
fn valid_line_height(value: &str) -> bool {
    if value == "normal" {
        return true;
    }
    let n = ["rem", "rlh", "px", "em", "lh", "%"]
        .into_iter()
        .find_map(|suffix| value.strip_suffix(suffix))
        .unwrap_or(value);
    n.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && n.as_bytes().last().is_some_and(u8::is_ascii_digit)
        && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && n.parse::<f64>().is_ok_and(|v| v.is_finite() && v > 0.)
}

/// 原生分页（**新增 API，需 Maintainer 评审**，见 docs/pagination.md）。`opts` 的视口尺寸是
/// `@page { size: auto }` 时的页盒尺寸；排版用的视口是页面区域（页盒减去页边距）。
pub fn render_paged(
    html: &str,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    page: &PageOptions,
) -> Result<PagedOutput, String> {
    layout_with_pages(
        DomTree::parse_document(html),
        base_dir,
        opts,
        axes,
        RasterMode::Portable,
        Some(page),
    )
    .map(|(output, _, _, pages)| PagedOutput { output, pages })
}

fn layout(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    raster: RasterMode,
) -> Result<(LayoutOutput, FontRegistry, Scene), String> {
    layout_with_pages(document, base_dir, opts, axes, raster, None)
        .map(|(output, fonts, scene, _)| (output, fonts, scene))
}

fn layout_with_pages(
    document: ParsedDocument,
    base_dir: &Path,
    opts: &RenderOptions,
    axes: &Axes<'_>,
    raster: RasterMode,
    page: Option<&PageOptions>,
) -> Result<(LayoutOutput, FontRegistry, Scene, Vec<Page>), String> {
    if !valid_line_height(&opts.line_height)
        || axes.short_mode().is_none()
        || !matches!(axes.theme, "light" | "dark" | "sepia")
        || [
            opts.font_size_px,
            axes.scale,
            opts.device_pixel_ratio,
            opts.viewport_width,
            opts.viewport_height,
            opts.font_size_px * axes.scale * 1e6,
        ]
        .iter()
        .any(|v| !v.is_finite() || *v <= 0.)
    {
        return Err("矩阵组合含非法维度".into());
    }
    if opts.matrix_injection != MatrixInjection::Layer && *axes != Axes::default() {
        return Err("非默认书写模式、主题或缩放需要 layer 注入".into());
    }
    let ParsedDocument { mut dom, mode } = document;
    let injection = opts.matrix_injection;
    if let Some(css) = injection.head_style_element(opts.font_size_px, &opts.line_height) {
        // #22 之前 main 版提取器：`document.head.prepend(<style>)`，DOM 与层叠都按真实元素处理。
        dom.prepend_style_to_head(&css)
            .ok_or_else(|| "文档没有 <head>，无法按 style-element 方式注入矩阵样式".to_owned())?;
    }
    let adopted = (injection == MatrixInjection::Layer).then(|| AdoptedSheet {
        css: axes.css(opts.font_size_px, &opts.line_height),
        predeclared_layer: Some(MatrixInjection::LAYER_NAME),
    });
    let mut font_registry = FontRegistry::new();
    let mut style_engine =
        load_document_styles(&dom, base_dir, adopted.as_ref(), &mut font_registry)?;
    style_engine.quirks = mode == QuirksMode::Quirks;
    // 分页时视口是首页的页面区域（css-page-3 §3.2；Blink 的初始包含块按首页求）。各页的页盒与
    // 页边距由页面选择器决定，先用调用方视口求一次样式，得到根元素样式、用到的页名与首页页名。
    let mut styles =
        style_engine.compute_tree_with_viewport(&dom, opts.viewport_width, opts.viewport_height);
    let model = page.and_then(|options| {
        let root = dom.document_element()?;
        let root_style = styles.get(&root)?;
        let names: std::collections::BTreeSet<String> = styles
            .values()
            .filter_map(|s| s.columns.page.clone())
            .collect();
        Some(style_engine.page_model(
            root_style,
            &names,
            [opts.viewport_width, opts.viewport_height],
            opts.font_size_px * axes.scale,
            options,
            opts.viewport_width,
            opts.viewport_height,
        ))
    });
    let [viewport_width, viewport_height] = match (&model, dom.document_element()) {
        (Some(model), Some(root)) => {
            let key = crate::paged::first_page_key(&dom, &styles, root);
            model.setup(&key).area()
        }
        _ => [opts.viewport_width, opts.viewport_height],
    };
    if [viewport_width, viewport_height] != [opts.viewport_width, opts.viewport_height] {
        styles = style_engine.compute_tree_with_viewport(&dom, viewport_width, viewport_height);
    }
    let hyphenation = match &opts.hyphen_data_dir {
        Some(dir) => HyphenationRegistry::from_dir(dir)?,
        None => HyphenationRegistry::empty(),
    };
    let cfg = LayoutConfig {
        case_id: opts.case_id.clone(),
        variant: axes.id(opts),
        viewport_width,
        viewport_height,
        device_pixel_ratio: opts.device_pixel_ratio,
    };
    let (output, scene, pages) = layout_scene_paged(
        &dom,
        &styles,
        &font_registry,
        &hyphenation,
        &cfg,
        raster,
        model.as_ref(),
    )?;
    Ok((output, font_registry, scene, pages))
}
