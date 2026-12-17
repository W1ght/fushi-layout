//! L1 布局树比对。
//!
//! 判定：两端树结构一致（同路径、同标签、同文本节点、同字素簇），且每个矩形的四个分量
//! 相差都不超过容差。默认容差 1/64 px，即 Chromium `LayoutUnit` 的精度。
//!
//! `fl-tree/2` 起元素还按段比对（Issue #43）：段数不一致单独报 [`Mismatch::FragmentCount`]
//! （断在哪一行 / 哪一栏不同，逐段位置已无意义），段数一致时逐段报 [`Mismatch::FragmentRect`]。
//! 未分段的元素两端都只有 `rect` 这一段，不会重复报 `BoxRect` 之外的差异。

use fl_tree::{BoxNode, Cluster, LayoutDump, Rect, TextRun};
use serde::Serialize;

/// 默认容差：1/64 CSS px。
pub const DEFAULT_TOLERANCE: f64 = 1.0 / 64.0;

/// 路线图 Q1 的几何上限。仅作诊断，不参与 L1 守卫。
pub const STRUCTURE_TOLERANCE: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Quality {
    pub q1_geometry: bool,
    pub q2: bool,
}

/// 从严格差异中筛选结构错误，避免再遍历和复制整棵树。
/// fl-tree/2 没有行号、栏号，几何候选不能独自证明实际断点一致。
pub fn quality(
    reference: &LayoutDump,
    actual: &LayoutDump,
    tolerance: f64,
    differences: &[Mismatch],
) -> Quality {
    let strict;
    let mismatches = if tolerance == DEFAULT_TOLERANCE {
        differences
    } else {
        strict = compare(reference, actual, DEFAULT_TOLERANCE);
        &strict
    };
    Quality {
        q2: mismatches.is_empty(),
        q1_geometry: mismatches.iter().all(|m| match m {
            Mismatch::BoxRect {
                reference, actual, ..
            }
            | Mismatch::FragmentRect {
                reference, actual, ..
            } => rect_close(reference, actual, STRUCTURE_TOLERANCE),
            Mismatch::ClusterRect {
                reference, actual, ..
            } => rects_close(reference, actual, STRUCTURE_TOLERANCE),
            _ => false,
        }),
    }
}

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
    /// 同一位置节点的 `path` 字段不一致（说明某端路径生成有误）。
    Path {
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
    /// 元素的段数不一致（例如参考端跨两栏、被测端留在一栏）。段数按
    /// [`BoxNode::fragment_rects`] 计：省略 `fragments` 记作一段。
    FragmentCount {
        path: String,
        reference: usize,
        actual: usize,
    },
    /// 段数一致时，第 `index` 段（按片段顺序，从 0 起）的 border box 不一致。
    FragmentRect {
        path: String,
        index: usize,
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
    /// 字素簇文本一致但 UTF-16 偏移不一致（常见于误用 UTF-8 字节偏移）。
    ClusterOffset {
        path: String,
        node_index: u32,
        index: usize,
        text: String,
        reference: u32,
        actual: u32,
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

/// 统计所有矩形不一致中的最大分量偏差（CSS px），用于命令行摘要诊断。
pub fn max_rect_delta(mismatches: &[Mismatch]) -> Option<f64> {
    let mut max_delta: Option<f64> = None;
    let mut update = |a: &Rect, b: &Rect| {
        for d in [
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
            (a.width - b.width).abs(),
            (a.height - b.height).abs(),
        ] {
            if d.is_finite() {
                max_delta = Some(max_delta.map_or(d, |cur| cur.max(d)));
            }
        }
    };
    for m in mismatches {
        match m {
            Mismatch::BoxRect {
                reference, actual, ..
            }
            | Mismatch::FragmentRect {
                reference, actual, ..
            } => update(reference, actual),
            Mismatch::ClusterRect {
                reference, actual, ..
            } if reference.len() == actual.len() => {
                for (r, a) in reference.iter().zip(actual) {
                    update(r, a);
                }
            }
            _ => {}
        }
    }
    max_delta
}

fn float_eq(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && a == b
}

fn compare_meta(reference: &LayoutDump, actual: &LayoutDump, out: &mut Vec<Mismatch>) {
    let r = &reference.meta;
    let a = &actual.meta;
    if r.case_id != a.case_id {
        out.push(Mismatch::Meta {
            field: "case_id",
            reference: r.case_id.clone(),
            actual: a.case_id.clone(),
        });
    }
    if r.variant != a.variant {
        out.push(Mismatch::Meta {
            field: "variant",
            reference: r.variant.clone(),
            actual: a.variant.clone(),
        });
    }
    if !float_eq(r.viewport.width, a.viewport.width)
        || !float_eq(r.viewport.height, a.viewport.height)
    {
        out.push(Mismatch::Meta {
            field: "viewport",
            reference: format!("{}x{}", r.viewport.width, r.viewport.height),
            actual: format!("{}x{}", a.viewport.width, a.viewport.height),
        });
    }
    if !float_eq(r.device_pixel_ratio, a.device_pixel_ratio) {
        out.push(Mismatch::Meta {
            field: "device_pixel_ratio",
            reference: r.device_pixel_ratio.to_string(),
            actual: a.device_pixel_ratio.to_string(),
        });
    }
}

fn rect_close(a: &Rect, b: &Rect, tolerance: f64) -> bool {
    if !tolerance.is_finite() || tolerance < 0.0 {
        return false;
    }
    let close =
        |x: f64, y: f64| -> bool { x.is_finite() && y.is_finite() && (x - y).abs() <= tolerance };
    close(a.x, b.x) && close(a.y, b.y) && close(a.width, b.width) && close(a.height, b.height)
}

fn rects_close(a: &[Rect], b: &[Rect], tolerance: f64) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| rect_close(x, y, tolerance))
}

fn compare_box(r: &BoxNode, a: &BoxNode, tolerance: f64, out: &mut Vec<Mismatch>) {
    if r.path != a.path {
        out.push(Mismatch::Path {
            reference: r.path.clone(),
            actual: a.path.clone(),
        });
    }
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
    compare_fragments(r, a, tolerance, out);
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

/// 逐段比对（`fl-tree/2`）。两端都未分段时各自只有 `rect` 一段，已由 `BoxRect` 比过，直接跳过。
fn compare_fragments(r: &BoxNode, a: &BoxNode, tolerance: f64, out: &mut Vec<Mismatch>) {
    let (rf, af) = (r.fragment_rects(), a.fragment_rects());
    if rf.len() != af.len() {
        out.push(Mismatch::FragmentCount {
            path: r.path.clone(),
            reference: rf.len(),
            actual: af.len(),
        });
        return;
    }
    if rf.len() < 2 {
        return;
    }
    for (index, (rr, ar)) in rf.iter().zip(af).enumerate() {
        if !rect_close(rr, ar, tolerance) {
            out.push(Mismatch::FragmentRect {
                path: r.path.clone(),
                index,
                reference: *rr,
                actual: *ar,
            });
        }
    }
}

fn compare_texts(
    path: &str,
    r: &[TextRun],
    a: &[TextRun],
    tolerance: f64,
    out: &mut Vec<Mismatch>,
) {
    if r.len() != a.len()
        || r.iter()
            .zip(a)
            .any(|(rt, at)| rt.node_index != at.node_index)
    {
        out.push(Mismatch::TextNodes {
            path: path.to_owned(),
            reference: r.iter().map(|t| t.node_index).collect(),
            actual: a.iter().map(|t| t.node_index).collect(),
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
    if r.len() != a.len() || r.iter().zip(a).any(|(rc, ac)| rc.text != ac.text) {
        // 字素簇切分不同（UAX #29 实现差异）——位置逐个比已无意义。
        out.push(Mismatch::Clusters {
            path: path.to_owned(),
            node_index,
            reference: r.iter().map(|c| c.text.clone()).collect(),
            actual: a.iter().map(|c| c.text.clone()).collect(),
        });
        return;
    }
    for (index, (rc, ac)) in r.iter().zip(a).enumerate() {
        if rc.offset != ac.offset {
            out.push(Mismatch::ClusterOffset {
                path: path.to_owned(),
                node_index,
                index,
                text: rc.text.clone(),
                reference: rc.offset,
                actual: ac.offset,
            });
        }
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
