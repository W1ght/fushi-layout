//! 脚本几何 / 计算样式查询与排版引擎之间的桥（CSSOM View「强制同步布局」）。
//!
//! `fl_script` 不依赖排版引擎（依赖方向是 `fl_engine → fl_script`），所以几何来源以
//! [`LayoutProvider`] 注入（[`crate::ScriptConfig::layout_provider`]）：
//!
//! - 脚本读 `getBoundingClientRect` / `offset*` / `client*` / `scroll*` / `getComputedStyle` 时，
//!   若 DOM 自上次布局以来变过（垫片在每个会改树的原生调用上推进「布局代」），就把当前文档
//!   序列化交给提供者排一次版，结果按代缓存；没变就直接读缓存。这与 Blink 的
//!   `Document::UpdateStyleAndLayout`（读几何前若样式 / 布局脏则同步重排）是同一个机制。
//! - 引擎结果按 `fl-tree/1` 的元素路径（从 `<html>` 起每层取「在父元素的元素子节点里的下标」）
//!   对回脚本 DOM 的节点：两端解析同一份序列化 HTML，路径天然一致，与 `fl_tree::BoxNode::path`
//!   同一口径，不依赖 id / class。
//! - 没有提供者时（单独使用 `fl_script`、单元测试）退回旧的近似：渲染中的元素 100×20、
//!   未渲染的 0×0，计算样式只有 `ScriptDom::computed_style_map` 的简化级联。

use std::collections::{BTreeMap, HashMap};
use std::fmt::Debug;

use serde::Serialize;

use crate::dom::{NodeId, NodeKind, ScriptDom};

/// 排版引擎标记层序的注入元素带这个属性，不计入元素路径（与 `fl_engine::export` 一致）。
pub const MATRIX_LAYER_MARKER: &str = "data-fl-matrix-layer-order";

/// 一个矩形（CSS 像素，视口坐标；文档不滚动，所以也等于文档坐标）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct LayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 单个元素的布局结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ElementLayout {
    /// 是否生成盒子（自身与祖先都不是 `display: none`，自身不是 `display: contents`）。
    /// 不生成盒子的元素 `getClientRects()` 为空、`offsetParent` 为 `null`、几何全为 0。
    pub has_box: bool,
    /// border box。
    pub border_box: LayoutRect,
    /// 各片段的 border box（行内元素跨行时每行一个，供 `getClientRects`）；空时只用 `border_box`。
    pub fragments: Vec<LayoutRect>,
    /// 上、右、下、左边框宽度（`clientTop` / `clientLeft` 与 `client*` 的扣减量）。
    pub border: [f64; 4],
    /// 可滚动溢出区域尺寸（`scrollWidth` / `scrollHeight`；至少为 padding box 尺寸）。
    pub scroll_size: [f64; 2],
    /// 已解析的计算样式（`getComputedStyle` 的取值，键为小写属性名，含 `--*` 自定义属性）。
    /// 未列出的属性由 `ScriptDom::computed_style_map` 的简化级联补齐。
    pub style: BTreeMap<String, String>,
}

/// 一次布局的结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LayoutSnapshot {
    /// 视口宽高（`innerWidth` / `innerHeight`，根元素的 `clientWidth` / `clientHeight`）。
    pub viewport: [f64; 2],
    /// 元素路径 → 布局结果。
    pub elements: HashMap<String, ElementLayout>,
}

/// 由宿主（排版引擎）实现的同步布局。
///
/// 在会话的工作线程里同步调用，期间不经过 QuickJS 轮询点：实现应当只做有界的排版工作。
/// 结果必须只由 `html` 决定（全平台逐字节一致），不得读真实时间或宿主环境。
pub trait LayoutProvider: Send + Sync + Debug {
    /// 排版一份完整文档（[`ScriptDom::serialize_document`] 的输出）。
    fn layout(&self, html: &str) -> Result<LayoutSnapshot, String>;
}

/// 节点在主文档里的元素路径（`fl-tree/1` 口径）；不是元素或未连入主文档时为 `None`。
pub fn element_path(dom: &ScriptDom, id: NodeId) -> Option<String> {
    let mut segments: Vec<usize> = Vec::new();
    let mut cur = id;
    loop {
        let node = dom.node(cur)?;
        if !matches!(node.kind, NodeKind::Element { .. }) {
            return None;
        }
        let parent = node.parent?;
        let parent_node = dom.node(parent)?;
        if matches!(parent_node.kind, NodeKind::Document) {
            // 到了根元素：必须是主文档的 `<html>`。
            if parent != dom.document || dom.document_element() != Some(cur) {
                return None;
            }
            break;
        }
        let mut index = 0usize;
        let mut found = false;
        for &sibling in &parent_node.children {
            if sibling == cur {
                found = true;
                break;
            }
            if dom.tag_name(sibling).is_some() && dom.attr(sibling, MATRIX_LAYER_MARKER).is_none() {
                index += 1;
            }
        }
        if !found {
            return None;
        }
        segments.push(index);
        cur = parent;
    }
    segments.reverse();
    let parts: Vec<String> = segments.iter().map(usize::to_string).collect();
    Some(parts.join("/"))
}

/// 会话内的布局缓存：按垫片推进的「布局代」失效。
#[derive(Debug, Default)]
pub(crate) struct LayoutCache {
    epoch: Option<u64>,
    snapshot: Option<LayoutSnapshot>,
    /// 最近一次布局失败的原因（失败时退回近似几何，原因只上报一次）。
    pub(crate) last_error: Option<String>,
}

impl LayoutCache {
    /// 确保缓存是 `epoch` 代的布局：代没变直接复用，否则同步调用提供者重排。
    pub(crate) fn refresh(&mut self, epoch: u64, provider: &dyn LayoutProvider, dom: &ScriptDom) {
        if self.epoch == Some(epoch) {
            return;
        }
        self.epoch = Some(epoch);
        let html = dom.serialize_document();
        match provider.layout(&html) {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.last_error = None;
            }
            Err(e) => {
                self.snapshot = None;
                self.last_error = Some(e);
            }
        }
    }

    /// 当前缓存的布局（最近一次布局失败时为 `None`）。
    pub(crate) fn current(&self) -> Option<&LayoutSnapshot> {
        self.snapshot.as_ref()
    }
}

/// 交给垫片的单个元素几何（JSON）。坐标都相对视口。
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct GeometryReply {
    /// 是否生成盒子。
    pub has_box: bool,
    pub rect: LayoutRect,
    pub fragments: Vec<LayoutRect>,
    /// 上、右、下、左边框宽度。
    pub border: [f64; 4],
    pub scroll_width: f64,
    pub scroll_height: f64,
    /// 视口宽高。
    pub viewport: [f64; 2],
    /// 计算样式里决定 `offsetParent` 的两项（`position`、`display`）。
    pub position: String,
    pub display: String,
    /// `overflow-x` / `overflow-y`（决定元素是否为滚动容器，`scrollTop` 能否设置）。
    pub overflow: [String; 2],
    /// 是否由引擎排版得出（`false` 为无提供者时的近似）。
    pub exact: bool,
}

/// 无提供者时的近似几何（保持引入提供者之前的行为：渲染中 100×20，否则 0×0）。
pub(crate) fn approximate_geometry(dom: &ScriptDom, id: NodeId) -> GeometryReply {
    let rendered = dom.is_rendered(id);
    let (w, h) = if rendered { (100.0, 20.0) } else { (0.0, 0.0) };
    let style = dom.computed_style_map(id);
    GeometryReply {
        has_box: rendered,
        rect: LayoutRect {
            x: 0.0,
            y: 0.0,
            width: w,
            height: h,
        },
        fragments: Vec::new(),
        border: [0.0; 4],
        scroll_width: w,
        scroll_height: h,
        viewport: [360.0, 640.0],
        position: style.get("position").cloned().unwrap_or_else(|| "static".into()),
        display: style.get("display").cloned().unwrap_or_else(|| "inline".into()),
        overflow: overflow_pair(&style),
        exact: false,
    }
}

/// 从布局快照取一个元素的几何；元素不在快照里（未连入主文档、子文档里的节点）时按无盒处理。
pub(crate) fn geometry_from_snapshot(
    snapshot: &LayoutSnapshot,
    dom: &ScriptDom,
    id: NodeId,
) -> GeometryReply {
    let fallback_style = dom.computed_style_map(id);
    let entry = element_path(dom, id).and_then(|p| snapshot.elements.get(&p));
    let pick = |key: &str, default: &str| -> String {
        entry
            .and_then(|e| e.style.get(key))
            .or_else(|| fallback_style.get(key))
            .cloned()
            .unwrap_or_else(|| default.to_owned())
    };
    let position = pick("position", "static");
    let display = pick("display", "inline");
    let overflow = [pick("overflow-x", ""), pick("overflow-y", "")];
    let overflow = if overflow[0].is_empty() && overflow[1].is_empty() {
        overflow_pair(&fallback_style)
    } else {
        overflow
    };
    match entry {
        Some(e) if e.has_box => GeometryReply {
            has_box: true,
            rect: e.border_box,
            fragments: e.fragments.clone(),
            border: e.border,
            scroll_width: e.scroll_size[0],
            scroll_height: e.scroll_size[1],
            viewport: snapshot.viewport,
            position,
            display,
            overflow,
            exact: true,
        },
        _ => GeometryReply {
            viewport: snapshot.viewport,
            position,
            display,
            overflow,
            exact: true,
            ..GeometryReply::default()
        },
    }
}

/// 简化级联里的 `overflow-x` / `overflow-y`（缺省时由 `overflow` 简写给出，再缺省为 `visible`）。
fn overflow_pair(style: &BTreeMap<String, String>) -> [String; 2] {
    let short = style.get("overflow").map(String::as_str).unwrap_or("visible");
    let mut parts = short.split_ascii_whitespace();
    let x = parts.next().unwrap_or("visible").to_owned();
    let y = parts.next().map_or_else(|| x.clone(), str::to_owned);
    [
        style.get("overflow-x").cloned().unwrap_or(x),
        style.get("overflow-y").cloned().unwrap_or(y),
    ]
}

/// `getComputedStyle` 的取值：简化级联打底，引擎的已解析值覆盖其上。
pub(crate) fn computed_style_from_snapshot(
    snapshot: Option<&LayoutSnapshot>,
    dom: &ScriptDom,
    id: NodeId,
) -> BTreeMap<String, String> {
    let mut map = dom.computed_style_map(id);
    if let Some(entry) = snapshot
        .zip(element_path(dom, id))
        .and_then(|(s, p)| s.elements.get(&p))
    {
        for (k, v) in &entry.style {
            map.insert(k.clone(), v.clone());
        }
    }
    map
}
