//! 原生分页里行内尺寸不同的页：从该页起按它的行内尺寸重排，再把各段拼接起来。
//!
//! Blink 的分页根（`PaginatedRootLayoutAlgorithm::Layout`）逐页调用 `LayoutPageContainer`：每页先按
//! 页面选择器求出页盒（`StyleForPage`），再以本页页面区域的尺寸为碎片容器，从上一页留下的断点记号
//! （`BlockBreakToken` / `InlineBreakToken`）续排。所以碎片容器的行内尺寸变化时，续排的块盒按新的
//! 可用行内尺寸求宽度，段落从断开处的文本偏移按新宽度重新断行。
//!
//! 引擎先整体排版再碎片化，碎片容器的行内尺寸在一次排版里是固定的。这里按同样的语义分段：
//!
//! 1. 首段按首页页面区域排版并碎片化，同时记下每页起点的断点记号（`ResumeAt`：块级盒之前，或
//!    段落里某个行首的逻辑缓冲区位置；它们与行内尺寸无关）。
//! 2. 找到当前段里第一张行内尺寸与本段排版尺寸不同的非空白页 k，以第 k 页的页面区域为视口重排
//!    整份文档：段落在记号处强制断行（Blink 从文本偏移续排），碎片化时第 k 页起点之前的内容全部进入
//!    胶片带外的前导区，从记号处断开（`column_layout::Resume`）。第 k 页起的页面接在已有页之后。
//!    第 k 页之前各页的断点在上一段里已经确定（Blink 也是先排完前一页才续排），不受重排影响。
//! 3. 重复第 2 步直到各页都按自己的行内尺寸排过。记号不能表示的起点（断在只有高度的块的
//!    块向尺寸里）沿用上一段的排版，从后面的页继续找。
//! 4. 拼接：每段只取自己负责的那些页。胶片带上各段占据互不重叠的区间，绘制命令包进裁剪到本段
//!    区间的图层，L1 的盒矩形与字素簇矩形按片段中点所在的区间取舍后合并。
//!
//! 只有一段时（各页行内尺寸相同）不做任何拼接，输出与逐段之前完全相同。
use super::column_layout::{PagedFragments, Resume};
use super::{
    export, layout_run, page_margin_layout, union_rect, DisplayList, Embed, FragmentTree,
    InlineItem, LayoutConfig, LayoutContext, LayoutOutput, NodeId, PassObservations, Rect, RunEnv,
    RunOutput, Scene, TextNodeClusters,
};
use crate::display_list::DisplayItem;
use crate::frame::Clip;
use crate::paged::{Page, PageModel};
use std::collections::{BTreeMap, BTreeSet};

/// 分段次数上限。每段至少前进一页，正常远达不到；仅用于保证终止。
const MAX_RUNS: usize = 256;
/// 行内尺寸相同的判定容差（页面区域由同一组声明求得，相同的页逐位相等）。
const SAME_SIZE: f64 = 1e-6;
/// 拼接裁剪的有限边界（2^22 px）。前导区在胶片带外 2^23 px 处，总在裁剪范围之外。
const CLIP_LIMIT: f64 = 4_194_304.;

/// 行盒首个行内项在逻辑行缓冲区里的字节位置（`Tracks::line_starts`）。
pub(super) fn line_start_offset(items: &[InlineItem], start: usize) -> usize {
    items.get(start).map_or(usize::MAX, |item| item.buf_start)
}

impl LayoutContext<'_> {
    /// 接续排版要求段落 `container` 在第 `next` 个行内项之前断行：它是逻辑缓冲区里起点等于
    /// 记号位置的第一个行内项。
    pub(super) fn resumes_line_at(
        &self,
        container: NodeId,
        items: &[InlineItem],
        next: usize,
    ) -> bool {
        let Some(&offset) = self.tracks.forced_line_starts.get(&container) else {
            return false;
        };
        next > 0
            && items.get(next).is_some_and(|item| item.buf_start == offset)
            && items[next - 1].buf_start < offset
    }
}

/// 一段排版及它负责的第一页（真实页序号）。
struct Segment {
    first: usize,
    run: RunOutput,
}

impl Segment {
    fn paged(&self) -> &PagedFragments {
        self.run.paged.as_ref().expect("分页排版带有碎片化结果")
    }
}

/// 页面区域沿行内轴的尺寸。
fn inline_size(page: &Page, vertical: bool) -> f64 {
    if vertical {
        page.page_area.height
    } else {
        page.page_area.width
    }
}

/// 原生分页的一遍排版结果与本遍的观察结果（见 `layout::settle_layout`）。
type PagedPass = ((LayoutOutput, Scene, Vec<Page>), PassObservations);

/// 原生分页：逐段排版、碎片化并拼接，最后绘制页边距盒并导出。
pub(super) fn layout_pages(
    env: &RunEnv<'_>,
    source_dom: &crate::dom::DomTree,
    cfg: &LayoutConfig,
    model: &PageModel,
    embed: &mut Embed<'_>,
) -> Result<PagedPass, String> {
    let first = layout_run(
        env,
        [cfg.viewport_width, cfg.viewport_height],
        Some((model, None)),
        embed,
    )?
    .expect("首段排版没有接续起点");
    let mut segments = vec![Segment {
        first: 0,
        run: first,
    }];
    // 在最后一段里从这一页起寻找行内尺寸不同的页。
    let mut from = 1;
    while segments.len() < MAX_RUNS {
        let last = segments.last().expect("至少有一段");
        let paged = last.paged();
        let Some(page) = paged.pages.iter().find(|p| {
            p.index >= from.max(last.first + 1)
                && !p.blank
                && (inline_size(p, paged.vertical) - paged.inline_size).abs() > SAME_SIZE
                && matches!(paged.starts.get(&p.index), Some(Some(_)))
        }) else {
            break;
        };
        let k = page.index;
        let resume = Resume {
            first: k,
            frames: paged.frames[..=k].to_vec(),
            at: paged.starts[&k].expect("已筛选出可接续的起点"),
        };
        let viewport = [page.page_area.width, page.page_area.height];
        from = k + 1;
        // 接续排版至少要排出第 k 页；否则第 k 页沿用当前段，继续向后找。
        if let Some(run) = layout_run(env, viewport, Some((model, Some(&resume))), embed)?
            .filter(|run| run.paged.as_ref().is_some_and(|p| p.pages.len() > k))
        {
            segments.push(Segment { first: k, run });
        }
    }
    let Stitched {
        mut scene,
        box_rects,
        box_fragments,
        text_clusters,
        pages,
        doc_size,
        hit_map,
        script_geometry,
        observations,
    } = stitch(env, segments);

    // 页边距盒在页面内容之后绘制（Blink 的页容器先排页盒边框盒，再排页边距盒）。
    page_margin_layout::paint_margin_boxes(env, model, &pages, &mut scene);
    let display_list = DisplayList {
        width: doc_size.0,
        height: doc_size.1,
        items: std::mem::take(&mut scene.legacy),
    };
    let layout_dump = export::dump(
        cfg,
        FragmentTree {
            dom: source_dom,
            root: env.root,
            box_rects,
            box_fragments,
            text_clusters,
        },
    );
    Ok((
        (
            LayoutOutput {
                display_list,
                layout_dump,
                hit_map,
                script_geometry,
            },
            scene,
            pages,
        ),
        observations,
    ))
}

/// 拼接结果。命中区域、脚本几何与观察结果取首段（各段排的是同一份文档，首段覆盖首页）。
struct Stitched {
    scene: Scene,
    box_rects: BTreeMap<NodeId, Rect>,
    /// 跨段盒的逐段矩形（fl-tree/2 的 `fragments`）：各段落在本段区间里的片段按段序拼接。
    box_fragments: BTreeMap<NodeId, Vec<Rect>>,
    text_clusters: BTreeMap<NodeId, TextNodeClusters>,
    pages: Vec<Page>,
    doc_size: (f64, f64),
    hit_map: crate::transform3d::HitMap,
    script_geometry: export::ScriptGeometry,
    observations: PassObservations,
}

/// 胶片带上的一段区间 `[lo, hi)`（物理 x）。
#[derive(Clone, Copy)]
struct Span {
    lo: f64,
    hi: f64,
}

impl Span {
    fn contains(self, x: f64) -> bool {
        self.lo <= x && x < self.hi
    }

    fn contains_rect(self, r: Rect) -> bool {
        self.contains(r.x + r.width / 2.)
    }
}

/// 旧显示列表项的代表 x（矩形与装饰线取中点，字形段取首个字形的原点）。
fn item_x(item: &DisplayItem) -> Option<f64> {
    match item {
        DisplayItem::FillRect { rect, .. } | DisplayItem::BorderRect { rect, .. } => {
            Some(rect.x + rect.width / 2.)
        }
        DisplayItem::GlyphRun { glyphs, .. } => glyphs.first().map(|g| g.x),
        DisplayItem::TextDecoration { x, width, .. } => Some(x + width / 2.),
    }
}

fn stitch(env: &RunEnv<'_>, segments: Vec<Segment>) -> Stitched {
    if segments.len() == 1 {
        let segment = segments.into_iter().next().expect("恰有一段");
        let run = segment.run;
        let pages = run.paged.map(|p| p.pages).unwrap_or_default();
        return Stitched {
            scene: run.scene,
            box_rects: run.box_rects,
            box_fragments: run.fragments,
            text_clusters: run.text_clusters,
            pages,
            doc_size: run.doc_size,
            hit_map: run.hit_map,
            script_geometry: run.script_geometry,
            observations: run.observations,
        };
    }
    let leftward = segments[0].paged().leftward;
    // 各段负责的页：[first_i, first_{i+1})，末段到它的最后一页。
    let mut pages: Vec<Page> = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        let end = segments.get(i + 1).map_or(usize::MAX, |next| next.first);
        pages.extend(
            segment
                .paged()
                .pages
                .iter()
                .filter(|p| p.index >= segment.first && p.index < end)
                .cloned(),
        );
    }
    // 段与段之间的分界：前一段末页与后一段首页的页盒之间（有页间距时取间距中线）。
    let boundary = |k: usize| -> f64 {
        let (before, after) = (&pages[k - 1].page_box, &pages[k].page_box);
        if leftward {
            (before.x + after.x + after.width) / 2.
        } else {
            (before.x + before.width + after.x) / 2.
        }
    };
    let spans: Vec<Span> = (0..segments.len())
        .map(|i| {
            let start = (i > 0).then(|| boundary(segments[i].first));
            let end = segments.get(i + 1).map(|next| boundary(next.first));
            let (lo, hi) = if leftward { (end, start) } else { (start, end) };
            Span {
                lo: lo.unwrap_or(f64::NEG_INFINITY),
                hi: hi.unwrap_or(f64::INFINITY),
            }
        })
        .collect();

    // L1：各节点取各段落在本段区间里的片段（跨段盒的逐段矩形，否则整个盒），求并集。
    let mut ids: BTreeSet<NodeId> = BTreeSet::new();
    for segment in &segments {
        ids.extend(segment.run.box_rects.keys().copied());
    }
    let mut box_rects = BTreeMap::new();
    let mut box_fragments = BTreeMap::new();
    for id in ids {
        let mut acc: Option<Rect> = None;
        let mut kept: Vec<Rect> = Vec::new();
        for (segment, span) in segments.iter().zip(&spans) {
            let parts: Vec<Rect> = match segment.run.fragments.get(&id) {
                Some(parts) => parts.clone(),
                None => segment
                    .run
                    .box_rects
                    .get(&id)
                    .copied()
                    .into_iter()
                    .collect(),
            };
            for part in parts.into_iter().filter(|&r| span.contains_rect(r)) {
                acc = Some(acc.map_or(part, |a| union_rect(a, part)));
                kept.push(part);
            }
        }
        if kept.len() > 1 {
            box_fragments.insert(id, kept);
        }
        // 不落在任何区间里的盒（如 display: none 的零矩形）沿用首段的矩形。
        if let Some(rect) = acc.or_else(|| segments[0].run.box_rects.get(&id).copied()) {
            box_rects.insert(id, rect);
        }
    }

    // 字素簇：逐簇取各段落在本段区间里的矩形。
    let mut segments = segments;
    let base_clusters = std::mem::take(&mut segments[0].run.text_clusters);
    let mut text_clusters = BTreeMap::new();
    for (id, mut clusters) in base_clusters {
        for (index, rects) in clusters.rects.iter_mut().enumerate() {
            let mut merged: Vec<Rect> = rects
                .iter()
                .copied()
                .filter(|&r| spans[0].contains_rect(r))
                .collect();
            for (segment, span) in segments.iter().zip(&spans).skip(1) {
                if let Some(other) = segment
                    .run
                    .text_clusters
                    .get(&id)
                    .and_then(|tc| tc.rects.get(index))
                {
                    merged.extend(other.iter().copied().filter(|&r| span.contains_rect(r)));
                }
            }
            *rects = merged;
        }
        text_clusters.insert(id, clusters);
    }

    // 绘制：每段的命令包进裁剪到本段区间的图层；旧显示列表按项的代表 x 取舍。
    let doc_size = segments[0].run.doc_size;
    let hit_map = std::mem::take(&mut segments[0].run.hit_map);
    let script_geometry = std::mem::take(&mut segments[0].run.script_geometry);
    let observations = std::mem::take(&mut segments[0].run.observations);
    let mut scene = Scene::new(env.dpr, env.mode);
    for (segment, span) in segments.into_iter().zip(spans) {
        let lo = span.lo.max(-CLIP_LIMIT);
        let hi = span.hi.min(CLIP_LIMIT);
        let clip = Clip {
            rect: Rect {
                x: lo,
                y: -CLIP_LIMIT,
                width: (hi - lo).max(0.),
                height: 2. * CLIP_LIMIT,
            },
            radii: [[0.; 2]; 4],
            transform: None,
        };
        scene.append_clipped(segment.run.scene, clip, |item| {
            item_x(item).is_some_and(|x| span.contains(x))
        });
    }
    Stitched {
        scene,
        box_rects,
        box_fragments,
        text_clusters,
        pages,
        doc_size,
        hit_map,
        script_geometry,
        observations,
    }
}
