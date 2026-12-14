//! 嵌套浏览上下文（`<iframe>` 子框架，HTML §4.8.5）。
//!
//! 对齐 Blink：`LayoutIFrame`（`LayoutEmbeddedContent`）是替换元素，子文档在自己的 `LocalFrameView`
//! 里独立排版，视口（初始包含块）等于 iframe 的内容盒；子文档按自己的样式表、字体与画布背景绘制，
//! 再作为整块内容画进内容盒并按内容盒裁剪。子框架默认透明：子文档根 / body 没有背景时透出父文档。
//!
//! 子文档的来源按 HTML 规范的「处理 iframe 属性」：
//! - 有 `srcdoc` 属性（哪怕为空）即为 iframe srcdoc 文档：基准 URL 取父文档的，文档模式固定为无怪异模式；
//! - 否则看 `src`：缺省、空串或 `about:blank` 为空白文档（只有 `html` / `head` / `body`）；
//!   `data:text/html` 按 data URL 解码；其余不带协议的相对路径按父文档目录解析为本地文件；
//!   网络地址等其它协议不加载（参考端拦截外网请求，这类用例本身不产出参考答案）。
//! - 同一 URL 在祖先链里最多出现一次（Blink `HTMLFrameOwnerElement::IsURLAllowed`：允许一层自引用）。
//!
//! 矩阵注入在参考端经 `Page.addScriptToEvaluateOnNewDocument` 注入每个框架的每个新文档，
//! 子文档因此与主文档使用同一份矩阵样式（字号、行高、主题、`data-fl-flow` 书写模式）。
//!
//! 带脚本的子文档由 `--scripts` 的脚本协调器先执行脚本、结算共用的虚拟时钟，再把各子文档
//! 脚本执行后的 DOM 序列化成 [`SubframeDoc`] 树交给流水线（见 `docs/interaction-steps.md` 的子框架语义）。
use std::path::{Path, PathBuf};

use crate::data_url::{is_data_url, is_remote_or_unsupported_scheme, parse_data_url};
use crate::fonts::LoadedFont;
use crate::frame::Frame;

/// Blink `Page::kMaxNumberOfFrames`：一页最多 1000 个子框架，超出的不再加载。
pub const MAX_FRAMES: usize = 1000;

/// 已确定内容的子文档（脚本执行后的快照，或无脚本时直接读取的源文档）。
#[derive(Debug, Clone, PartialEq)]
pub struct SubframeDoc {
    /// 子文档 HTML。
    pub html: String,
    /// 解析相对路径（样式表、图片、字体、孙框架）的目录。
    pub base_dir: PathBuf,
    /// 是否为 iframe srcdoc 文档（HTML 规范：srcdoc 文档不进入怪异模式）。
    pub srcdoc: bool,
    /// 本文档里按树序排列的每个 `<iframe>` 元素对应的子文档；`None` 表示该 iframe 没有可渲染的文档。
    pub children: Vec<Option<SubframeDoc>>,
}

/// 按 iframe 属性解析出的子文档来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameSource {
    /// iframe srcdoc 文档（属性原文）。
    Srcdoc(String),
    /// `about:blank`（含未设置 `src`）。
    Blank,
    /// 本地文件（父文档目录下的相对路径，或 `file:` URL）。
    File(PathBuf),
    /// `data:text/html` 文档（已解码的文本）。
    Data(String),
    /// 不加载：网络地址、非 HTML 的 data URL、`javascript:` 等。
    Unavailable,
}

/// HTML §4.8.5「处理 iframe 属性」：先看 `srcdoc`，再看 `src`。
pub fn frame_source(srcdoc: Option<&str>, src: Option<&str>, base_dir: &Path) -> FrameSource {
    if let Some(doc) = srcdoc {
        return FrameSource::Srcdoc(doc.to_owned());
    }
    // URL 解析前去掉首尾的 ASCII 空白（HTML「解析 URL」）；空串即 about:blank。
    let url = src
        .unwrap_or("")
        .trim_matches(|c: char| matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' '));
    if url.is_empty() {
        return FrameSource::Blank;
    }
    let lower = url.to_ascii_lowercase();
    if lower == "about:blank"
        || lower.starts_with("about:blank#")
        || lower.starts_with("about:blank?")
    {
        return FrameSource::Blank;
    }
    if is_data_url(url) {
        return match parse_data_url(url) {
            Ok(data) if data.media_type == "text/html" => FrameSource::Data(data.decode_text()),
            _ => FrameSource::Unavailable,
        };
    }
    if is_remote_or_unsupported_scheme(url) {
        return FrameSource::Unavailable;
    }
    FrameSource::File(crate::style::resolve_local_path(base_dir, url))
}

/// `sandbox` 属性（HTML §4.8.5）：只关心脚本与同源两个标志。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sandbox {
    /// 是否允许脚本（没有 `sandbox` 属性，或带 `allow-scripts`）。
    pub scripts: bool,
    /// 是否保留文档的源（没有 `sandbox` 属性，或带 `allow-same-origin`）；否则为不透明源。
    pub same_origin: bool,
}

impl Sandbox {
    /// 按 ASCII 大小写不敏感的空白分隔标记解析。
    pub fn parse(attr: Option<&str>) -> Self {
        let Some(tokens) = attr else {
            return Self {
                scripts: true,
                same_origin: true,
            };
        };
        let has = |name: &str| {
            tokens
                .split_ascii_whitespace()
                .any(|t| t.eq_ignore_ascii_case(name))
        };
        Self {
            scripts: has("allow-scripts"),
            same_origin: has("allow-same-origin"),
        }
    }

    /// 子框架的沙箱标志继承父框架已有的限制（HTML「iframe 沙箱标志」取并集）。
    pub fn within(self, parent: Self) -> Self {
        Self {
            scripts: self.scripts && parent.scripts,
            same_origin: self.same_origin && parent.same_origin,
        }
    }
}

/// 已绘制好的子文档：物化后的帧，以及帧里每个字体（与 `frame.fonts` 下标一一对应）。
pub(crate) struct Subframe {
    pub frame: Frame,
    pub fonts: Vec<LoadedFont>,
}

/// 排版到 iframe 时向流水线请求子文档。
pub(crate) struct FrameRequest<'a> {
    /// 该 iframe 在本文档全部 `<iframe>` 元素里的树序下标。
    pub ordinal: usize,
    pub srcdoc: Option<&'a str>,
    pub src: Option<&'a str>,
    /// 子文档视口（CSS px），即对齐到 CSS 像素网格后的内容盒尺寸。
    pub viewport: [f64; 2],
}

/// 同一 URL 在祖先链里最多出现一次。`ancestors` 是从直接父文档到顶层的文档路径（规范化后）。
pub fn recursion_allowed(path: &Path, ancestors: &[PathBuf]) -> bool {
    ancestors.iter().filter(|a| a.as_path() == path).count() < 2
}

/// 规范化本地文档路径，用于自引用判断；取不到时用原路径。
pub fn normalized(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_follows_srcdoc_then_src() {
        let base = Path::new("base");
        assert_eq!(
            frame_source(Some(""), Some("a.html"), base),
            FrameSource::Srcdoc(String::new())
        );
        assert_eq!(frame_source(None, None, base), FrameSource::Blank);
        assert_eq!(frame_source(None, Some(" \n"), base), FrameSource::Blank);
        assert_eq!(
            frame_source(None, Some("ABOUT:BLANK"), base),
            FrameSource::Blank
        );
        assert_eq!(
            frame_source(None, Some("a.html#x"), base),
            FrameSource::File(base.join("a.html"))
        );
        assert_eq!(
            frame_source(None, Some("https://example.invalid/"), base),
            FrameSource::Unavailable
        );
        assert_eq!(
            frame_source(None, Some("data:text/html,%3Cp%3Ex"), base),
            FrameSource::Data("<p>x".into())
        );
        assert_eq!(
            frame_source(None, Some("data:text/plain,x"), base),
            FrameSource::Unavailable
        );
    }

    #[test]
    fn sandbox_tokens() {
        let none = Sandbox::parse(None);
        assert!(none.scripts && none.same_origin);
        let empty = Sandbox::parse(Some(""));
        assert!(!empty.scripts && !empty.same_origin);
        let both = Sandbox::parse(Some(" ALLOW-SCRIPTS\tallow-same-origin "));
        assert!(both.scripts && both.same_origin);
        assert!(!both.within(empty).scripts);
    }

    #[test]
    fn one_level_of_self_reference() {
        let a = PathBuf::from("a");
        assert!(recursion_allowed(&a, &[]));
        assert!(recursion_allowed(&a, std::slice::from_ref(&a)));
        assert!(!recursion_allowed(
            &a,
            &[a.clone(), PathBuf::from("b"), a.clone()]
        ));
    }

    fn render(html: &str) -> crate::frame::Frame {
        // 基准目录取仓库根（锁定字体表的相对路径从这里解析）。
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let opts = crate::RenderOptions {
            case_id: "frame.html".into(),
            viewport_width: 200.,
            viewport_height: 100.,
            device_pixel_ratio: 2.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: crate::style::MatrixInjection::Layer,
            hyphen_data_dir: None,
        };
        crate::pipeline::render_parsed_frame(
            crate::dom::DomTree::parse_document(html),
            &repo,
            &opts,
            &crate::pipeline::Axes::default(),
        )
        .unwrap()
        .2
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> crate::fragments::Rect {
        crate::fragments::Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn child_document_paints_inside_the_clipped_content_box() {
        use crate::frame::{Clip, Command};
        let frame = render(
            "<!doctype html><style>body{margin:0}iframe{margin:5px;width:60px;height:30px;\
             border:3px solid #000;padding:2px;border-radius:9px}</style>\
             <iframe srcdoc=\"<style>body{margin:4px;background:#0a0b0c}div{width:500px;height:6px;background:#a0b0c0}</style><div></div>\"></iframe>",
        );
        let content = rect(10., 10., 60., 30.);
        let start = frame
            .commands
            .iter()
            .position(|c| {
                matches!(c, Command::Push { opacity, clip: Some(Clip { rect, radii }) }
                    if *opacity == 1. && *rect == content && radii[0] == [4.; 2])
            })
            .expect("内容盒裁剪");
        let child = &frame.commands[start + 1..];
        // 子文档的根背景铺满它的视口（内容盒），子元素按子视口坐标平移到内容盒里。
        assert!(child
            .iter()
            .any(|c| matches!(c, Command::Box { rect: r, color, .. }
            if *r == content && *color == [10, 11, 12, 255])));
        assert!(child
            .iter()
            .any(|c| matches!(c, Command::Box { rect: r, color, .. }
            if *r == rect(14., 14., 500., 6.) && *color == [160, 176, 192, 255])));
    }

    #[test]
    fn missing_and_remote_documents_leave_the_box_empty() {
        use crate::frame::Command;
        let frame = render(
            "<!doctype html><style>body{margin:0}iframe{width:40px;height:20px;border:0}</style>\
             <iframe src=\"https://example.invalid/\"></iframe><iframe src=\"no-such-file.html\"></iframe>",
        );
        assert!(!frame
            .commands
            .iter()
            .any(|c| matches!(c, Command::Push { clip: Some(_), .. })));
    }

    #[test]
    fn child_text_reuses_the_parent_font_entries() {
        use crate::frame::Command;
        let face =
            "@font-face{font-family:Probe;src:url(crates/fl_engine/tests/corpus/assets/ahem.woff)}";
        let frame = render(&format!(
            "<!doctype html><style>{face}body{{margin:0;font-family:Probe}}iframe{{width:80px;height:30px;border:0}}</style>\
             x<iframe srcdoc=\"<style>{face}body{{margin:0;font-family:Probe}}</style>y\"></iframe>"
        ));
        let fonts: std::collections::BTreeSet<usize> = frame
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::GlyphRun { font, .. } => Some(*font),
                _ => None,
            })
            .collect();
        assert_eq!(
            fonts.len(),
            1,
            "父子文档的同一字体只登记一次：{:?}",
            frame.fonts
        );
    }
}
