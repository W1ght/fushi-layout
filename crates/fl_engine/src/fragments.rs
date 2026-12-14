//! 排版结束时的几何数据。元素与文字依旧使用 DOM 的节点编号，保留原有树序，
//! 无需复制整棵 DOM 或提前为每个节点生成字符串路径。

use crate::dom::{DomTree, NodeId};
use crate::text::GraphemeSlice;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 相对视口的物理坐标，单位为 CSS 像素。
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 原始字素簇与最终矩形一一对应。一个簇可能不可见，也可能跨行。
#[derive(Debug, Clone)]
pub(crate) struct TextNodeClusters {
    pub slices: Vec<GraphemeSlice>,
    pub rects: Vec<Vec<Rect>>,
}

pub(crate) struct FragmentTree<'a> {
    pub dom: &'a DomTree,
    pub root: NodeId,
    pub box_rects: BTreeMap<NodeId, Rect>,
    /// 被分段元素的逐段 border box（CSS Fragmentation：跨行的行内盒按行序、跨栏的块按栏序），
    /// 并集即 `box_rects` 里的矩形。只登记两段及以上的元素，一段的元素不出现。
    /// 绘制按段画背景与边框用的是同一份数据，对照导出时原样转成 `fl-tree/2` 的 `fragments`。
    pub box_fragments: BTreeMap<NodeId, Vec<Rect>>,
    pub text_clusters: BTreeMap<NodeId, TextNodeClusters>,
}
