//! 词典脚本的同步布局提供者：实现 [`fl_script::LayoutProvider`]，让脚本读到的几何与计算样式
//! 来自本引擎的真实排版（CSSOM View 的「读几何前先同步布局」）。
//!
//! 每次布局：按渲染同一套矩阵参数（视口、字号、注入方式）排一遍版，取 `fl-tree/1` 转储里的
//! border box、引擎的脚本几何补充（行内盒逐行片段、夹取后的滚动偏移，[`ScriptGeometry`]）；
//! 再按同一份 DOM 做一次层叠，取边框宽度与 `getComputedStyle` 的已解析长属性（简写由
//! `fl_script::shorthand` 从长属性拼出）。结果按元素路径（`fl_tree::BoxNode::path` 口径）交给
//! `fl_script`，与脚本 DOM 的节点一一对应。
//!
//! 层叠用的 DOM 与排版用的 DOM 由同一份文档做同样的注入得到，节点编号一致，所以
//! [`ScriptGeometry`] 的键（源 DOM 节点）可以直接按元素路径查到。
//!
//! 只依赖输入 HTML 与构造时给定的参数：同一份文档在各平台得到逐字节相同的结果。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use fl_script::{ElementLayout, LayoutProvider, LayoutRect, LayoutSnapshot};
use fl_tree::BoxNode;
use html5ever::interface::QuirksMode;

use crate::dom::{DomTree, NodeId, NodeKind, ParsedDocument};
use crate::export::ScriptGeometry;
use crate::fonts::FontRegistry;
use crate::pipeline::{render_parsed_dom, Axes};
use crate::style::{
    load_document_styles, AdoptedSheet, BoxSizing, ComputedStyle, Direction, Display,
    FlexDirection, LengthOrAuto, LengthPercentage, LineHeight, ListStylePosition, ListStyleType,
    MatrixInjection, Overflow, Position, TextAlign, WhiteSpace, WritingMode,
};
use crate::RenderOptions;

/// 与 `fl_engine::export` 相同：标记层序的注入元素不计入元素路径。
const MATRIX_LAYER_MARKER: &str = "data-fl-matrix-layer-order";

/// 记住最近这么多份文档的布局（布局是 HTML 的纯函数；交互步骤每步都从头重放脚本，
/// 前面步骤的中间状态会反复出现）。
const MEMO_ENTRIES: usize = 32;

/// 以给定矩阵参数排版的布局提供者（默认横排、浅色、原始缩放，与脚本对照用例一致）。
#[derive(Debug, Clone)]
pub struct EngineLayout {
    base_dir: PathBuf,
    opts: RenderOptions,
    memo: Arc<Mutex<Vec<(String, LayoutSnapshot)>>>,
}

impl EngineLayout {
    pub fn new(base_dir: PathBuf, opts: RenderOptions) -> Self {
        Self {
            base_dir,
            opts,
            memo: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn compute(&self, html: &str) -> Result<LayoutSnapshot, String> {
        let document = DomTree::parse_document(html);
        let (styled_dom, styles) = cascade(&document, &self.base_dir, &self.opts)?;
        let (output, _fonts) =
            render_parsed_dom(document, &self.base_dir, &self.opts, &Axes::default())?;
        let paths = element_paths(&styled_dom);
        let mut elements = HashMap::new();
        collect(
            &output.layout_dump.root,
            &Inputs {
                paths: &paths,
                styles: &styles,
                dom: &styled_dom,
                geometry: &output.script_geometry,
            },
            true,
            &mut elements,
        );
        Ok(LayoutSnapshot {
            viewport: [self.opts.viewport_width, self.opts.viewport_height],
            elements,
        })
    }
}

impl LayoutProvider for EngineLayout {
    fn layout(&self, html: &str) -> Result<LayoutSnapshot, String> {
        if let Ok(memo) = self.memo.lock() {
            if let Some((_, hit)) = memo.iter().find(|(k, _)| k == html) {
                return Ok(hit.clone());
            }
        }
        let snapshot = self.compute(html)?;
        if let Ok(mut memo) = self.memo.lock() {
            if memo.len() >= MEMO_ENTRIES {
                memo.remove(0);
            }
            memo.push((html.to_owned(), snapshot.clone()));
        }
        Ok(snapshot)
    }
}

/// 与 `pipeline::layout` 相同的层叠准备（注入方式、采纳样式表、怪异模式），只算样式不排版。
fn cascade(
    document: &ParsedDocument,
    base_dir: &std::path::Path,
    opts: &RenderOptions,
) -> Result<(DomTree, BTreeMap<NodeId, ComputedStyle>), String> {
    let mut dom = document.dom.clone();
    let injection = opts.matrix_injection;
    if let Some(css) = injection.head_style_element(opts.font_size_px, &opts.line_height) {
        dom.prepend_style_to_head(&css)
            .ok_or_else(|| "文档没有 <head>，无法按 style-element 方式注入矩阵样式".to_owned())?;
    }
    let axes = Axes::default();
    let adopted = (injection == MatrixInjection::Layer).then(|| AdoptedSheet {
        css: axes.css(opts.font_size_px, &opts.line_height),
        predeclared_layer: Some(MatrixInjection::LAYER_NAME),
    });
    let mut fonts = FontRegistry::new();
    let mut engine = load_document_styles(&dom, base_dir, adopted.as_ref(), &mut fonts)?;
    engine.quirks = document.mode == QuirksMode::Quirks;
    let styles = engine.compute_tree_with_viewport(&dom, opts.viewport_width, opts.viewport_height);
    Ok((dom, styles))
}

/// 元素路径 → 节点（从 `<html>` 起，每层取「在父元素的元素子节点里的下标」）。
fn element_paths(dom: &DomTree) -> HashMap<String, NodeId> {
    let mut out = HashMap::new();
    let Some(root) = dom.document_element() else {
        return out;
    };
    let mut stack: Vec<(NodeId, String)> = vec![(root, String::new())];
    while let Some((id, path)) = stack.pop() {
        let mut index = 0usize;
        for &child in &dom.node(id).children {
            if !matches!(dom.node(child).kind, NodeKind::Element { .. })
                || dom.attr(child, MATRIX_LAYER_MARKER).is_some()
            {
                continue;
            }
            let child_path = if path.is_empty() {
                index.to_string()
            } else {
                format!("{path}/{index}")
            };
            stack.push((child, child_path));
            index += 1;
        }
        out.insert(path, id);
    }
    out
}

fn rect(r: &fl_tree::Rect) -> LayoutRect {
    LayoutRect {
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
    }
}

/// 一个盒子及其后代（未被裁剪的部分）覆盖到的最右 / 最下边（可滚动溢出的来源）。
fn overflow_extent(
    node: &BoxNode,
    paths: &HashMap<String, NodeId>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> (f64, f64) {
    let r = &node.rect;
    let mut right = r.x + r.width;
    let mut bottom = r.y + r.height;
    let clips = paths
        .get(&node.path)
        .and_then(|id| styles.get(id))
        .is_some_and(|s| s.overflow_x != Overflow::Visible || s.overflow_y != Overflow::Visible);
    if !clips {
        let (cr, cb) = content_extent(node, paths, styles);
        right = right.max(cr);
        bottom = bottom.max(cb);
    }
    (right, bottom)
}

/// 子盒子与直接文本的覆盖范围（不含自身边框盒）。
fn content_extent(
    node: &BoxNode,
    paths: &HashMap<String, NodeId>,
    styles: &BTreeMap<NodeId, ComputedStyle>,
) -> (f64, f64) {
    let mut right = f64::NEG_INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for run in &node.texts {
        for cluster in &run.clusters {
            for r in &cluster.rects {
                right = right.max(r.x + r.width);
                bottom = bottom.max(r.y + r.height);
            }
        }
    }
    for child in &node.children {
        // 没有盒子的后代（display: none）转储为零矩形，不计入溢出。
        if child.rect.width == 0.0 && child.rect.height == 0.0 && child.children.is_empty() {
            continue;
        }
        let (cr, cb) = overflow_extent(child, paths, styles);
        right = right.max(cr);
        bottom = bottom.max(cb);
    }
    (right, bottom)
}

/// [`collect`] 的只读输入。
struct Inputs<'a> {
    paths: &'a HashMap<String, NodeId>,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    dom: &'a DomTree,
    geometry: &'a ScriptGeometry,
}

fn collect(
    node: &BoxNode,
    inp: &Inputs<'_>,
    ancestors_rendered: bool,
    out: &mut HashMap<String, ElementLayout>,
) {
    let id = inp.paths.get(&node.path).copied();
    let style = id.and_then(|id| inp.styles.get(&id));
    let rendered = ancestors_rendered && style.is_some_and(|s| s.display != Display::None);
    let has_box = rendered && style.is_some_and(|s| s.display != Display::Contents);
    let border = style.map_or([0.0; 4], |s| s.border_width);
    let border_box = rect(&node.rect);
    let padding_w = (border_box.width - border[1] - border[3]).max(0.0);
    let padding_h = (border_box.height - border[0] - border[2]).max(0.0);
    let (cr, cb) = content_extent(node, inp.paths, inp.styles);
    let origin_x = border_box.x + border[3];
    let origin_y = border_box.y + border[0];
    // 引擎已把被滚动的后代平移 (−x, −y)：可滚动溢出按未滚动的位置算，要把偏移加回来。
    let scroll_offset = id
        .and_then(|id| inp.geometry.scroll_offsets.get(&id))
        .copied()
        .unwrap_or([0.0, 0.0]);
    // 滚动容器的可滚动溢出包含行末 / 块末内边距（LayoutNG，与 scroll_offset.rs 的夹取一致）。
    let end_padding = match style {
        Some(s) if s.overflow_x.clips() || s.overflow_y.clips() => [s.padding[1], s.padding[2]],
        _ => [0.0, 0.0],
    };
    let scroll_size = if has_box {
        [
            padding_w.max(cr - origin_x + scroll_offset[0] + end_padding[0]),
            padding_h.max(cb - origin_y + scroll_offset[1] + end_padding[1]),
        ]
    } else {
        [0.0, 0.0]
    };
    let fragments = match id.and_then(|id| inp.geometry.fragments.get(&id)) {
        Some(parts) if has_box && parts.len() > 1 => parts
            .iter()
            .map(|r| LayoutRect {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
            })
            .collect(),
        _ => Vec::new(),
    };
    let style_map = match (style, id) {
        (Some(s), Some(id)) => resolved_style(s, inp.dom, id, has_box.then_some(&border_box)),
        _ => BTreeMap::new(),
    };
    out.insert(
        node.path.clone(),
        ElementLayout {
            has_box,
            border_box: if has_box {
                border_box
            } else {
                LayoutRect::default()
            },
            fragments,
            border,
            scroll_size,
            style: style_map,
            scroll_offset: if has_box { scroll_offset } else { [0.0, 0.0] },
        },
    );
    for child in &node.children {
        collect(child, inp, rendered, out);
    }
}

/// CSS 数值序列化（Blink `String::Number`：至多 6 位有效数字，去掉末尾的 0）。不用超越函数。
fn css_number(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_owned();
    }
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let mut int_digits = 0i32;
    let mut a = v.abs();
    while a >= 1.0 {
        a /= 10.0;
        int_digits += 1;
    }
    let decimals = (6 - int_digits).clamp(0, 6) as usize;
    let mut s = format!("{v:.decimals$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = "0".to_owned();
    }
    s
}

fn px(v: f64) -> String {
    format!("{}px", css_number(v))
}

/// `rgb()` / `rgba()`：alpha 取能经 8 位往返的最短两位小数，否则三位（Blink 的颜色序列化）。
fn css_color(c: [u8; 4]) -> String {
    if c[3] == 255 {
        return format!("rgb({}, {}, {})", c[0], c[1], c[2]);
    }
    let a = f64::from(c[3]) / 255.0;
    let two = (a * 100.0).round() / 100.0;
    let alpha = if (two * 255.0).round() as u8 == c[3] {
        css_number(two)
    } else {
        css_number((a * 1000.0).round() / 1000.0)
    };
    format!("rgba({}, {}, {}, {alpha})", c[0], c[1], c[2])
}

fn length_or_auto(v: LengthOrAuto) -> String {
    match v {
        LengthOrAuto::Auto => "auto".to_owned(),
        LengthOrAuto::Px(p) => px(p),
        LengthOrAuto::Percent(p) => format!("{}%", css_number(p)),
        LengthOrAuto::Cqw(p) => format!("{}cqw", css_number(p)),
    }
}

fn length_percentage(v: &LengthPercentage) -> String {
    match v {
        LengthPercentage::Px(p) => px(*p),
        LengthPercentage::Percent(p) => format!("{}%", css_number(*p)),
        LengthPercentage::Expr { raw, .. } => raw.clone(),
    }
}

fn display_keyword(s: &ComputedStyle) -> String {
    let inline = matches!(s.display, Display::Inline | Display::InlineBlock);
    let role = format!("{:?}", s.table.role);
    let table = match role.as_str() {
        "Table" => Some(if inline { "inline-table" } else { "table" }),
        "Group" => Some("table-row-group"),
        "Header" => Some("table-header-group"),
        "Footer" => Some("table-footer-group"),
        "Row" => Some("table-row"),
        "Cell" => Some("table-cell"),
        "Caption" => Some("table-caption"),
        _ => None,
    };
    if let (Some(t), false) = (table, s.display == Display::None) {
        return t.to_owned();
    }
    if s.grid.active && s.display != Display::None {
        return if inline { "inline-grid" } else { "grid" }.to_owned();
    }
    match s.display {
        Display::None => "none",
        Display::Block if s.flow_root => "flow-root",
        Display::Block => "block",
        Display::ListItem => "list-item",
        Display::Inline => "inline",
        Display::InlineBlock => "inline-block",
        Display::Flex => "flex",
        Display::InlineFlex => "inline-flex",
        Display::Contents => "contents",
        Display::Ruby => "ruby",
        Display::RubyText => "ruby-text",
    }
    .to_owned()
}

fn overflow_keyword(o: Overflow) -> &'static str {
    match o {
        Overflow::Visible => "visible",
        Overflow::Clip => "clip",
        Overflow::Hidden => "hidden",
        Overflow::Scroll => "scroll",
        Overflow::Auto => "auto",
    }
}

/// 字体族名序列化：通用族与合法标识符原样，其余（含空格等）加双引号（Blink 的 font-family 序列化）。
fn font_family(families: &[String]) -> String {
    const GENERIC: &[&str] = &[
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "math",
        "emoji",
        "fangsong",
        "ui-serif",
        "ui-sans-serif",
        "ui-monospace",
        "ui-rounded",
        "-webkit-body",
    ];
    families
        .iter()
        .map(|f| {
            let ident = !f.is_empty()
                && !f.starts_with(|c: char| c.is_ascii_digit())
                && f
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii());
            if GENERIC.contains(&f.as_str()) || ident {
                f.clone()
            } else {
                format!("\"{}\"", f.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `getComputedStyle` 的已解析值（只列本引擎能精确给出的属性；其余由 `fl_script` 的简化级联补）。
fn resolved_style(
    s: &ComputedStyle,
    dom: &DomTree,
    id: NodeId,
    border_box: Option<&LayoutRect>,
) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    let mut put = |k: &str, v: String| {
        m.insert(k.to_owned(), v);
    };
    let display = display_keyword(s);
    put("display", display.clone());
    put(
        "position",
        match s.position {
            Position::Static => "static",
            Position::Relative => "relative",
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
            Position::Sticky => "sticky",
        }
        .to_owned(),
    );
    put("float", format!("{:?}", s.float).to_ascii_lowercase());
    put("box-sizing", match s.box_sizing {
        BoxSizing::ContentBox => "content-box",
        BoxSizing::BorderBox => "border-box",
    }
    .to_owned());
    put("color", css_color(s.color));
    put("background-color", css_color(s.background_color));
    put("font-size", px(s.font_size));
    put("font-weight", s.font_weight.to_string());
    if !s.font_family.is_empty() {
        put("font-family", font_family(&s.font_family));
    }
    put(
        "line-height",
        match s.line_height {
            LineHeight::Normal => "normal".to_owned(),
            LineHeight::Number(n) => px(n * s.font_size),
            LineHeight::LengthPx(p) => px(p),
        },
    );
    put(
        "text-align",
        match s.text_align {
            TextAlign::Start => "start",
            TextAlign::End => "end",
            TextAlign::Left => "left",
            TextAlign::Right => "right",
            TextAlign::Center => "center",
            TextAlign::Justify => "justify",
        }
        .to_owned(),
    );
    put(
        "white-space",
        match s.white_space {
            WhiteSpace::Normal => "normal",
            WhiteSpace::Nowrap => "nowrap",
            WhiteSpace::Pre => "pre",
            WhiteSpace::PreWrap => "pre-wrap",
            WhiteSpace::PreLine => "pre-line",
            WhiteSpace::BreakSpaces => "break-spaces",
        }
        .to_owned(),
    );
    put(
        "direction",
        match s.direction {
            Direction::Ltr => "ltr",
            Direction::Rtl => "rtl",
        }
        .to_owned(),
    );
    put(
        "writing-mode",
        match s.writing_mode {
            WritingMode::HorizontalTb => "horizontal-tb",
            WritingMode::VerticalRl => "vertical-rl",
            WritingMode::VerticalLr => "vertical-lr",
        }
        .to_owned(),
    );
    put("opacity", css_number(s.opacity));
    let ox = overflow_keyword(s.overflow_x);
    let oy = overflow_keyword(s.overflow_y);
    put("overflow-x", ox.to_owned());
    put("overflow-y", oy.to_owned());
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];
    let border_colors = s.border_flat_colors();
    for (i, side) in SIDES.iter().enumerate() {
        put(&format!("padding-{side}"), px(s.padding[i]));
        put(&format!("border-{side}-width"), px(s.border_width[i]));
        // 边框颜色的计算值（currentcolor 已解析）；边框样式关键字引擎不保存，由简化级联给出。
        put(&format!("border-{side}-color"), css_color(border_colors[i]));
        if !s.margin_auto[i] {
            put(&format!("margin-{side}"), px(s.margin[i]));
        }
        // top / right / bottom / left：未定位元素与 auto 都是 auto。
        let inset = match (&s.inset[i], s.position) {
            (_, Position::Static) | (None, _) => "auto".to_owned(),
            (Some(v), _) => length_percentage(v),
        };
        put(side, inset);
        let [h, v] = &s.border_radius[i];
        let (h, v) = (length_percentage(h), length_percentage(v));
        put(
            &format!("border-{}-radius", CORNERS[i]),
            if h == v { h } else { format!("{h} {v}") },
        );
    }
    put("flex-grow", css_number(s.flex_grow));
    put("flex-shrink", css_number(s.flex_shrink));
    put("flex-basis", length_or_auto(s.flex_basis));
    put(
        "flex-direction",
        match s.flex_direction {
            FlexDirection::Row => "row",
            FlexDirection::RowReverse => "row-reverse",
            FlexDirection::Column => "column",
            FlexDirection::ColumnReverse => "column-reverse",
        }
        .to_owned(),
    );
    put("flex-wrap", if s.flex_wrap { "wrap" } else { "nowrap" }.to_owned());
    // 间距 0 与 normal 在引擎里不可区分：只给非零值，其余由简化级联（初始 normal）给出。
    if s.row_gap > 0.0 {
        put("row-gap", px(s.row_gap));
    }
    if s.gap > 0.0 {
        put("column-gap", px(s.gap));
    }
    put(
        "list-style-type",
        match s.list_style_type {
            ListStyleType::Disc => "disc",
            ListStyleType::None => "none",
            ListStyleType::DisclosureClosed => "disclosure-closed",
            ListStyleType::DisclosureOpen => "disclosure-open",
            ListStyleType::Circle => "circle",
            ListStyleType::Square => "square",
            ListStyleType::Decimal => "decimal",
        }
        .to_owned(),
    );
    put(
        "list-style-position",
        match s.list_style_position {
            ListStylePosition::Outside => "outside",
            ListStylePosition::Inside => "inside",
        }
        .to_owned(),
    );
    put(
        "z-index",
        s.z_index.map_or_else(|| "auto".to_owned(), |z| z.to_string()),
    );
    // width / height 的已解析值：生成盒子的非行内元素取使用值（按 box-sizing 取内容盒或边框盒），
    // 否则取计算值（CSSOM §9 resolved value）。
    let inline = display == "inline" || display == "ruby" || display == "ruby-text";
    match border_box {
        Some(b) if !inline && dom.tag_name(id).is_some() => {
            let (w, h) = match s.box_sizing {
                BoxSizing::BorderBox => (b.width, b.height),
                BoxSizing::ContentBox => (
                    b.width - s.border_width[1] - s.border_width[3] - s.padding[1] - s.padding[3],
                    b.height - s.border_width[0] - s.border_width[2] - s.padding[0] - s.padding[2],
                ),
            };
            put("width", px(w.max(0.0)));
            put("height", px(h.max(0.0)));
        }
        _ => {
            put("width", length_or_auto(s.width));
            put("height", length_or_auto(s.height));
        }
    }
    for (k, v) in &s.custom_props {
        let key = if k.starts_with("--") {
            k.clone()
        } else {
            format!("--{k}")
        };
        m.insert(key, v.trim().to_owned());
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_serialize_like_blink() {
        assert_eq!(css_number(16.0), "16");
        assert_eq!(css_number(16.666_666_7), "16.6667");
        assert_eq!(css_number(0.5), "0.5");
        assert_eq!(css_number(-0.0), "0");
        assert_eq!(css_color([0, 0, 0, 0]), "rgba(0, 0, 0, 0)");
        assert_eq!(css_color([255, 0, 0, 128]), "rgba(255, 0, 0, 0.5)");
        assert_eq!(css_color([1, 2, 3, 255]), "rgb(1, 2, 3)");
    }

    #[test]
    fn element_paths_skip_marker_elements() {
        let dom = DomTree::parse("<html><head></head><body><p></p><div><i></i></div></body></html>");
        let paths = element_paths(&dom);
        assert_eq!(dom.tag_name(paths["1/1/0"]), Some("i"));
        assert_eq!(dom.tag_name(paths[""]), Some("html"));
    }
}
