//! 兼容输出与 fl-tree/1 适配层。只有导出时才计算元素路径、文本下标和转储元数据。

use crate::display_list::DisplayList;
use crate::dom::{NodeId, NodeKind};
use crate::fragments::{FragmentTree, Rect};
use crate::layout::LayoutConfig;
pub(crate) use fl_tree::Rect as LegacyRect;
use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Size, TextRun, SCHEMA};

/// 排版引擎完整输出：显示列表 + L1 布局树转储 + 脚本几何补充。
#[derive(Debug, Clone)]
pub struct LayoutOutput {
    pub display_list: DisplayList,
    pub layout_dump: LayoutDump,
    /// 不进 `fl-tree/1` 契约的补充几何，供脚本的 CSSOM View 查询（`script_layout.rs`）。
    pub script_geometry: ScriptGeometry,
}

/// 脚本几何补充，键为源 DOM 节点（排版前的文档节点，生成内容不在其中）。
#[derive(Debug, Clone, Default)]
pub struct ScriptGeometry {
    /// 跨多个片段的盒的各片段 border box：行内元素折行时每个行盒片段一个（含首尾片段的
    /// 行内边距 / 边框，即 Blink `LayoutInline::AbsoluteQuads` 的逐片段矩形），块盒跨列时
    /// 每列一个。只有一个片段的盒不列出（`getClientRects` 用 border box）。
    pub fragments: std::collections::BTreeMap<NodeId, Vec<Rect>>,
    /// 滚动容器实际采用的滚动偏移（夹取后），见 `scroll_offset.rs`。
    pub scroll_offsets: std::collections::BTreeMap<NodeId, [f64; 2]>,
    /// 各滚动容器的滚动位置取值区间 `[[x_min, x_max], [y_min, y_max]]`（滚动原点在右 / 下侧的
    /// 轴取非正值，见 `scroll_offset::scroll_origin`）。
    pub scroll_ranges: std::collections::BTreeMap<NodeId, [[f64; 2]; 2]>,
    /// 视口实际采用的滚动位置（`window.scrollX` / `scrollY`）。
    pub viewport_scroll: [f64; 2],
    /// 视口的滚动位置取值区间。
    pub viewport_scroll_range: [[f64; 2]; 2],
}

impl From<Rect> for fl_tree::Rect {
    fn from(r: Rect) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

impl From<fl_tree::Rect> for Rect {
    fn from(r: fl_tree::Rect) -> Self {
        Self {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }
}

pub(crate) fn dump(cfg: &LayoutConfig, mut tree: FragmentTree<'_>) -> LayoutDump {
    let root = tree.root;
    LayoutDump {
        schema: SCHEMA.to_owned(),
        meta: DumpMeta {
            engine: format!("fushi-layout/{}", env!("CARGO_PKG_VERSION")),
            case_id: cfg.case_id.clone(),
            variant: cfg.variant.clone(),
            viewport: Size {
                width: cfg.viewport_width,
                height: cfg.viewport_height,
            },
            device_pixel_ratio: cfg.device_pixel_ratio,
        },
        root: build_box_node(&mut tree, root, String::new()),
    }
}

fn build_box_node(tree: &mut FragmentTree<'_>, id: NodeId, path: String) -> BoxNode {
    let dom = tree.dom;
    let mut texts = Vec::new();
    let mut children = Vec::new();
    for (node_index, &child) in dom.node(id).children.iter().enumerate() {
        match &dom.node(child).kind {
            NodeKind::Text(_) => {
                // 初始化阶段已排除不可导出的文本。转移原有字符串，避免每个字素再分配一次。
                let Some(text) = tree.text_clusters.remove(&child) else {
                    continue;
                };
                debug_assert_eq!(text.slices.len(), text.rects.len());
                let clusters = text
                    .slices
                    .into_iter()
                    .zip(text.rects)
                    .map(|(slice, rects)| Cluster {
                        offset: slice.utf16_offset,
                        text: slice.text,
                        rects: rects.into_iter().map(Into::into).collect(),
                    })
                    .collect();
                texts.push(TextRun {
                    node_index: node_index as u32,
                    clusters,
                });
            }
            NodeKind::Element { .. } => {
                // 标记层序的元素不计入路径，文本下标仍按全部 DOM 子节点计算。
                if dom.attr(child, "data-fl-matrix-layer-order").is_some() {
                    continue;
                }
                let index = children.len();
                let child_path = if path.is_empty() {
                    index.to_string()
                } else {
                    format!("{path}/{index}")
                };
                children.push(build_box_node(tree, child, child_path));
            }
            _ => {}
        }
    }
    BoxNode {
        path,
        tag: dom.tag_name(id).unwrap_or_default().to_owned(),
        rect: tree.box_rects.get(&id).copied().unwrap_or_default().into(),
        texts,
        children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::DomTree;
    use crate::fragments::TextNodeClusters;
    use crate::text::segment_graphemes;
    use std::collections::BTreeMap;

    #[test]
    fn preserves_tree_paths_text_indices_offsets_and_all_rects() {
        let dom = DomTree::parse(
            "<html><head><style data-fl-matrix-layer-order></style><title>标题</title></head>\
             <body><p><!--注--><i></i>𠮷e\u{301}</p><div></div></body></html>",
        );
        let root = dom.document_element().unwrap();
        let body = dom.node(root).children[1];
        let p = dom.node(body).children[0];
        let text = dom.node(p).children[2];
        let first = Rect {
            x: 1.25,
            y: 2.0,
            width: 3.5,
            height: 4.0,
        };
        let second = Rect {
            x: 0.,
            y: 6.,
            ..first
        };
        let tree = FragmentTree {
            dom: &dom,
            root,
            box_rects: BTreeMap::from([(p, first)]),
            text_clusters: BTreeMap::from([(
                text,
                TextNodeClusters {
                    slices: segment_graphemes("𠮷e\u{301}"),
                    rects: vec![vec![], vec![first, second]],
                },
            )]),
        };
        let cfg = LayoutConfig {
            case_id: "export.html".to_owned(),
            variant: "w360-h640-dpr2-f16-lhnormal-hor-light-s1-step3".to_owned(),
            viewport_width: 360.0,
            viewport_height: 640.0,
            device_pixel_ratio: 2.0,
        };
        let exported = dump(&cfg, tree);
        let parsed = LayoutDump::from_json(&exported.to_json()).unwrap();
        assert_eq!(parsed, exported);
        assert_eq!(parsed.meta.variant, cfg.variant);
        assert_eq!(parsed.meta.case_id, cfg.case_id);
        let head = &parsed.root.children[0];
        assert_eq!(head.children.len(), 1);
        assert_eq!(head.children[0].tag, "title");
        assert_eq!(head.children[0].path, "0/0");
        assert!(head.children[0].texts.is_empty());
        let body = &parsed.root.children[1];
        assert_eq!(body.children[1].path, "1/1");
        assert_eq!(Rect::from(body.children[1].rect), Rect::default());
        let p = &body.children[0];
        assert_eq!(p.children[0].path, "1/0/0");
        assert_eq!(Rect::from(p.rect), first);
        assert_eq!(p.texts[0].node_index, 2);
        let clusters = &p.texts[0].clusters;
        assert_eq!(clusters.len(), 2);
        assert!(clusters[0].rects.is_empty());
        assert_eq!(clusters[1].offset, 2);
        assert_eq!(clusters[1].text, "e\u{301}");
        assert_eq!(clusters[1].rects, [first.into(), second.into()]);
    }
}
