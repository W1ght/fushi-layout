//! 静态章节原生分页。页号只在当前排版内有效，重排后按学习单位重新找页。
use super::{Anchor, Index};
use crate::{
    endpoint::{Endpoint, Reply},
    text::Model,
    Document, Error, Version,
};
use fl_engine::{
    paged::{PageOptions, PageSide},
    pipeline::{render_host_pages, HostPagePaint},
};
use fl_tree::Rect;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Target {
    Page {
        index: usize,
    },
    Anchor {
        anchor: Anchor,
    },
    Bookmark {
        chapter: String,
        char_offset: i64,
        norm: i32,
    },
}

#[derive(Clone, Copy)]
struct Location {
    page: usize,
    rect: Rect,
}

#[derive(Default, Clone)]
struct Range {
    first: Option<usize>,
    last: Option<usize>,
    count: usize,
}

pub(crate) struct Deck {
    book: HostPagePaint,
    locations: Vec<Option<Location>>,
    ranges: Vec<Range>,
    unplaced: usize,
    ordered: bool,
    reverse: bool,
}

impl Deck {
    fn build(doc: &Document, index: &Index) -> Result<Self, Error> {
        let s = &doc.snapshot;
        let (opts, axes) = s.view.layout_options(s.version.document);
        let book = render_host_pages(
            doc.parsed.clone(),
            &doc.root.dir,
            &opts,
            &axes,
            doc.root.source.clone(),
            s.view.pointers,
            &PageOptions::default(),
        )
        .map_err(Error::Render)?;
        let pages = book.paint.pages();
        if pages.is_empty() {
            return Err(Error::InvalidRange);
        }
        let model = Model::build(&doc.parsed.dom, &book.layout.layout_dump.root, &book.styles);
        let mut rects = std::collections::HashMap::new();
        for span in &model.body.spans {
            if let Some(r) = span.rects.iter().find(|r| r.width > 0. && r.height > 0.) {
                rects
                    .entry((
                        span.source.path.as_str(),
                        span.source.node_index,
                        span.source.offset,
                    ))
                    .or_insert(*r);
            }
        }
        let reverse = pages
            .get(1)
            .is_some_and(|p| p.page_box.x < pages[0].page_box.x);
        let mut ranges = vec![Range::default(); pages.len()];
        let mut locations = vec![None; index.units.len()];
        let mut unplaced = 0;
        let mut ordered = true;
        let mut prev = 0;
        for (i, u) in index.units.iter().enumerate() {
            let Some(&original) = model
                .paths
                .get(&u.parent)
                .and_then(|path| rects.get(&(path.as_str(), u.node, u.start)))
            else {
                unplaced += 1;
                continue;
            };
            let mut rect = original;
            let x = rect.x + rect.width / 2.;
            // 页盒按阅读顺序排列。允许 RTL、负坐标和按页变化的宽度。
            let page = pages.partition_point(|p| {
                let b = p.page_box;
                if reverse {
                    x < b.x
                } else {
                    x >= b.x + b.width
                }
            });
            let Some(p) = pages.get(page) else {
                unplaced += 1;
                continue;
            };
            let b = p.page_box;
            rect.x -= b.x;
            rect.y -= b.y;
            if x < b.x || x >= b.x + b.width || rect.y >= b.height || rect.y + rect.height <= 0. {
                unplaced += 1;
                continue;
            }
            locations[i] = Some(Location { page, rect });
            ordered &= prev <= page;
            prev = page;
            let r = &mut ranges[page];
            r.first.get_or_insert(i);
            r.last = Some(i);
            r.count += 1;
        }
        Ok(Self {
            book: book.paint,
            locations,
            ranges,
            unplaced,
            ordered,
            reverse,
        })
    }

    fn resolve(
        &self,
        index: &Index,
        target: Target,
    ) -> Result<(usize, Option<usize>, &'static str), Error> {
        let locate = |unit: usize, kind: &'static str| {
            self.locations
                .get(unit)
                .and_then(|v| *v)
                .map(|v| (v.page, Some(unit), kind))
                .ok_or(Error::InvalidRange)
        };
        match target {
            Target::Page { index: i } => Ok((i, None, "page")),
            Target::Anchor { anchor: a } => {
                if a.chapter != index.key
                    || index.units.get(a.unit).map(|u| u.cp as u32) != Some(a.cp)
                {
                    return Err(Error::InvalidRange);
                }
                locate(a.unit, "exact")
            }
            Target::Bookmark {
                chapter,
                char_offset,
                norm,
            } => {
                if chapter != index.key {
                    return Err(Error::InvalidRange);
                }
                if char_offset > 0 {
                    let unit = usize::try_from(char_offset).map_err(|_| Error::InvalidRange)?;
                    if unit >= index.units.len() {
                        return Ok((0, None, "invalid_start"));
                    }
                    return locate(unit, "exact");
                }
                if char_offset == 0 || norm <= 0 {
                    return Ok((0, None, "start"));
                }
                if norm >= 9900 {
                    return Ok((self.ranges.len() - 1, None, "end"));
                }
                let unit = index
                    .estimate(norm as u16, |i| self.locations[i].is_some())
                    .ok_or(Error::InvalidRange)?;
                locate(unit, "approximate")
            }
        }
    }
}

impl Endpoint {
    pub(crate) fn native_page(&mut self, version: Version, target: Target) -> Result<Reply, Error> {
        self.session.current(version)?;
        let doc = self.session.document.as_mut().ok_or(Error::Empty)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        if doc.pages.is_none() {
            doc.pages = Some(Box::new(Deck::build(doc, index)?));
        }
        let deck = doc.pages.as_mut().ok_or(Error::Empty)?;
        let (n, selected, landing) = deck.resolve(index, target)?;
        let range = deck.ranges.get(n).ok_or(Error::InvalidRange)?;
        let p = &deck.book.pages()[n];
        let side = match p.side {
            PageSide::Left => "left",
            PageSide::Right => "right",
        };
        let b = p.page_box;
        let mut area = p.page_area;
        area.x -= b.x;
        area.y -= b.y;
        let dpr = doc.snapshot.view.dpr;
        let w = (b.width * dpr).ceil();
        let h = (b.height * dpr).ceil();
        if !(1. ..=16384.).contains(&w) || !(1. ..=16384.).contains(&h) || w * h > 16_777_216. {
            return Err(Error::InvalidView);
        }
        let point = |unit: Option<usize>| -> Result<Value, Error> {
            let Some(i) = unit else {
                return Ok(Value::Null);
            };
            let u = &index.units[i];
            let loc = deck.locations[i].ok_or(Error::InvalidRange)?;
            let path = doc
                .snapshot
                .text
                .paths
                .get(&u.parent)
                .ok_or(Error::InvalidRange)?;
            Ok(
                json!({"unit":i,"cp":u.cp as u32,"path":path,"node_index":u.node,"offset":u.start,"rect":loc.rect}),
            )
        };
        let metadata = json!({"document":version.document,"revision":version.revision,"chapter":index.key,
            "page":n,"pages":deck.ranges.len(),"side":side,"reverse":deck.reverse,"area":area,
            "viewport":[b.width,b.height],"dpr":dpr,"first":point(range.first)?,"last":point(range.last)?,
            "count":range.count,"total":index.units.len(),"unplaced":deck.unplaced,"ordered":deck.ordered,
            "landing":landing,"selected":point(selected)?});
        let (frame, fonts) = deck.book.page_frame(n).map_err(Error::Render)?;
        let png = doc
            .snapshot
            .rasters
            .rasterize(frame, fonts)
            .map_err(Error::Render)?
            .encode_png()
            .map_err(|e| Error::Render(e.to_string()))?;
        Ok(Reply { metadata, png })
    }
}
