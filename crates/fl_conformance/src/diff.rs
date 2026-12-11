//! L1 布局树比对。
//!
//! 判定：两端树结构一致（同路径、同标签、同文本节点、同字素簇），且每个矩形的四个分量
//! 相差都不超过容差。默认容差 1/64 px，即 Chromium `LayoutUnit` 的精度。

use fl_tree::{BoxNode, Cluster, LayoutDump, Rect, TextRun};
use serde::Serialize;

/// 默认容差：1/64 CSS px。
pub const DEFAULT_TOLERANCE: f64 = 1.0 / 64.0;

/// 一处不一致。`path` 是元素路径，见 [`fl_tree::BoxNode::path`]。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Mismatch {
    /// 两端渲染环境不同，比较无意义。
    Meta {
        field: &'static str,
        reference: String,
        actual: String,
    },
    Tag {
        path: String,
        reference: String,
        actual: String,
    },
    MissingChild {
        path: String,
        index: usize,
    },
    ExtraChild {
        path: String,
        index: usize,
    },
    BoxRect {
        path: String,
        reference: Rect,
        actual: Rect,
    },
    TextNodes {
        path: String,
        reference: Vec<u32>,
        actual: Vec<u32>,
    },
    Clusters {
        path: String,
        node_index: u32,
        reference: Vec<String>,
        actual: Vec<String>,
    },
    ClusterRect {
        path: String,
        node_index: u32,
        offset: u32,
        text: String,
        reference: Vec<Rect>,
        actual: Vec<Rect>,
    },
}

/// 比较两份转储，返回全部不一致；空表示 L1 通过。
pub fn compare(reference: &LayoutDump, actual: &LayoutDump, tolerance: f64) -> Vec<Mismatch> {
    let mut out: Vec<Mismatch> = Vec::new();
    compare_meta(reference, actual, &mut out);
    compare_box(&reference.root, &actual.root, tolerance, &mut out);
    out
}

fn compare_meta(reference: &LayoutDump, actual: &LayoutDump, out: &mut Vec<Mismatch>) {
    let r = &reference.meta;
    let a = &actual.meta;
    let pairs: [(&'static str, String, String); 4] = [
        ("case_id", r.case_id.clone(), a.case_id.clone()),
        ("variant", r.variant.clone(), a.variant.clone()),
        (
            "viewport",
            format!("{}x{}", r.viewport.width, r.viewport.height),
            format!("{}x{}", a.viewport.width, a.viewport.height),
        ),
        (
            "device_pixel_ratio",
            r.device_pixel_ratio.to_string(),
            a.device_pixel_ratio.to_string(),
        ),
    ];
    for (field, reference, actual) in pairs {
        if reference != actual {
            out.push(Mismatch::Meta {
                field,
                reference,
                actual,
            });
        }
    }
}

fn rect_close(a: &Rect, b: &Rect, tolerance: f64) -> bool {
    (a.x - b.x).abs() <= tolerance
        && (a.y - b.y).abs() <= tolerance
        && (a.width - b.width).abs() <= tolerance
        && (a.height - b.height).abs() <= tolerance
}

fn rects_close(a: &[Rect], b: &[Rect], tolerance: f64) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| rect_close(x, y, tolerance))
}

fn compare_box(r: &BoxNode, a: &BoxNode, tolerance: f64, out: &mut Vec<Mismatch>) {
    if r.tag != a.tag {
        // 标签都对不上时子树比较只会产生噪音。
        out.push(Mismatch::Tag {
            path: r.path.clone(),
            reference: r.tag.clone(),
            actual: a.tag.clone(),
        });
        return;
    }
    if !rect_close(&r.rect, &a.rect, tolerance) {
        out.push(Mismatch::BoxRect {
            path: r.path.clone(),
            reference: r.rect,
            actual: a.rect,
        });
    }
    compare_texts(&r.path, &r.texts, &a.texts, tolerance, out);

    for (rc, ac) in r.children.iter().zip(&a.children) {
        compare_box(rc, ac, tolerance, out);
    }
    for index in a.children.len()..r.children.len() {
        out.push(Mismatch::MissingChild {
            path: r.path.clone(),
            index,
        });
    }
    for index in r.children.len()..a.children.len() {
        out.push(Mismatch::ExtraChild {
            path: r.path.clone(),
            index,
        });
    }
}

fn compare_texts(
    path: &str,
    r: &[TextRun],
    a: &[TextRun],
    tolerance: f64,
    out: &mut Vec<Mismatch>,
) {
    let r_idx: Vec<u32> = r.iter().map(|t| t.node_index).collect();
    let a_idx: Vec<u32> = a.iter().map(|t| t.node_index).collect();
    if r_idx != a_idx {
        out.push(Mismatch::TextNodes {
            path: path.to_owned(),
            reference: r_idx,
            actual: a_idx,
        });
        return;
    }
    for (rt, at) in r.iter().zip(a) {
        compare_clusters(
            path,
            rt.node_index,
            &rt.clusters,
            &at.clusters,
            tolerance,
            out,
        );
    }
}

fn compare_clusters(
    path: &str,
    node_index: u32,
    r: &[Cluster],
    a: &[Cluster],
    tolerance: f64,
    out: &mut Vec<Mismatch>,
) {
    let r_text: Vec<String> = r.iter().map(|c| c.text.clone()).collect();
    let a_text: Vec<String> = a.iter().map(|c| c.text.clone()).collect();
    if r_text != a_text {
        // 字素簇切分不同（UAX #29 实现差异）——位置逐个比已无意义。
        out.push(Mismatch::Clusters {
            path: path.to_owned(),
            node_index,
            reference: r_text,
            actual: a_text,
        });
        return;
    }
    for (rc, ac) in r.iter().zip(a) {
        if !rects_close(&rc.rects, &ac.rects, tolerance) {
            out.push(Mismatch::ClusterRect {
                path: path.to_owned(),
                node_index,
                offset: rc.offset,
                text: rc.text.clone(),
                reference: rc.rects.clone(),
                actual: ac.rects.clone(),
            });
        }
    }
}
