//! 宿主命令与回复。传输由调用端负责。资源根由宿主在构建实例时锁定，消息不能更改。
use crate::{
    overlay::{Highlight, Track},
    Error, Session, Snapshot, Version, View,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{ops::Range, path::Path};

pub(crate) mod chapter;
mod frames;
mod interactive;
use interactive::Scripts;

pub const PROTOCOL: u32 = 1;

fn package_parent(name: &str) -> Result<std::path::PathBuf, Error> {
    if name.contains(['\\', ':', '\0', '?', '#'])
        || name.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(Error::InvalidRequest);
    }
    Ok(Path::new(name)
        .parent()
        .ok_or(Error::InvalidRequest)?
        .to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    width: f64,
    height: f64,
    dpr: f64,
    font_size: f64,
    writing_mode: String,
    theme: String,
    #[serde(default)]
    pointers: Vec<crate::Pointer>,
}

impl Settings {
    fn checked(self) -> Result<View, Error> {
        if ![self.width, self.height, self.dpr, self.font_size]
            .into_iter()
            .all(|n| n.is_finite() && n > 0.)
            || !(6.0..=160.0).contains(&self.font_size)
            || !(0.5..=8.0).contains(&self.dpr)
            || !(1.0..=16384.0).contains(&(self.width * self.dpr))
            || !(1.0..=16384.0).contains(&(self.height * self.dpr))
            || (self.width * self.dpr).ceil() * (self.height * self.dpr).ceil() > 16_777_216.
        {
            return Err(Error::InvalidView);
        }
        Ok(View {
            width: self.width,
            height: self.height,
            dpr: self.dpr,
            font_size: self.font_size,
            writing_mode: self.writing_mode,
            theme: self.theme,
            pointers: crate::Pointers::new(&self.pointers),
            ..View::default()
        })
    }
}

/// 客户端仍持有的解码位图，按最近使用顺序排列。只能在同一个排版版本内拼接。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Retained {
    generation: u64,
    offsets: Vec<[f64; 2]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "op", rename_all = "snake_case")]
enum Request {
    LoadChapter {
        html: String,
        view: Settings,
        chapter: String,
        units: usize,
        entry: Option<String>,
    },
    PagePick {
        version: Version,
        page: usize,
        origin: chapter::pages::Point,
        focus: Option<chapter::pages::Point>,
    },
    NativePage {
        version: Version,
        target: chapter::pages::Target,
    },
    FlowSelect {
        version: Version,
        origin: chapter::Boundary,
        focus: chapter::Boundary,
    },
    ChapterExtent {
        version: Version,
    },
    ReadingNodes {
        version: Version,
        visible: [f64; 2],
    },
    ReadingLink {
        version: Version,
        path: String,
        page: Option<usize>,
        visible: Option<[f64; 2]>,
    },
    ReadingWindow {
        version: Version,
        visible: Option<[f64; 2]>,
    },
    FirstVisibleUnit {
        version: Version,
    },
    ChapterPoints {
        version: Version,
        offsets: Vec<usize>,
    },
    RestoreProgress {
        version: Version,
        chapter: String,
        norm: u16,
    },
    RestoreAnchor {
        version: Version,
        anchor: chapter::Anchor,
    },
    Load {
        html: String,
        view: Settings,
    },
    LoadResilient {
        #[serde(default)]
        frame_document: Option<String>,
        #[serde(default)]
        script_preloads: Vec<String>,
        html: String,
        view: Settings,
        scripts: bool,
    },
    LoadInteractive {
        #[serde(default)]
        frame_document: Option<String>,
        #[serde(default)]
        script_preloads: Vec<String>,
        html: String,
        view: Settings,
    },
    LoadRealtime {
        #[serde(default)]
        script_preloads: Vec<String>,
        html: String,
        view: Settings,
    },
    Tick {
        version: Version,
        elapsed_ms: u64,
    },
    Activate {
        version: Version,
        x: f64,
        y: f64,
    },
    SetValue {
        version: Version,
        x: f64,
        y: f64,
        value: String,
    },
    Reflow {
        version: Version,
        view: Settings,
    },
    Scroll {
        version: Version,
        retained: Option<Retained>,
        x: f64,
        y: f64,
    },
    Hit {
        version: Version,
        x: f64,
        y: f64,
    },
    Highlight {
        version: Version,
        start: usize,
        end: usize,
        color: [u8; 4],
    },
    Search {
        version: Version,
        query: String,
    },
    Frame {
        version: Version,
    },
    Close,
}

pub struct Reply {
    pub metadata: Value,
    pub png: Vec<u8>,
}

impl Snapshot {
    pub fn metadata(&self) -> Value {
        let entries = crate::semantics::metadata(&self.text.semantics);
        let mut result = json!({"scroll":self.layout.script_geometry.viewport_scroll,
            "limits":self.layout.script_geometry.viewport_scroll_range,
            "semantics":entries,"document":self.version.document,"revision":self.version.revision,
            "schema":self.frame.schema,"viewport":self.frame.viewport,"dpr":self.frame.dpr});
        if self.scroll_plan.is_some() {
            result["generation"] = json!(self.layout_revision);
        }
        result
    }

    pub fn png(&self) -> Result<Vec<u8>, Error> {
        self.rasters
            .rasterize(&self.frame, &self.fonts)
            .map_err(Error::Render)?
            .encode_png()
            .map_err(|e| Error::Render(e.to_string()))
    }
}

pub struct Endpoint {
    scripts: Scripts,
    card_commands: std::collections::BTreeSet<String>,
    session: Session,
    root: crate::Resources,
}

impl Endpoint {
    pub fn new(root: &Path) -> Result<Self, Error> {
        let root = crate::Resources::directory(root)?;
        Ok(Self {
            scripts: Scripts::Disabled,
            card_commands: Default::default(),
            session: Session::default(),
            root,
        })
    }

    /// 资源提供方由宿主指定，协议内的文档无法更改。
    pub fn package(provider: std::sync::Arc<dyn crate::ResourceProvider>) -> Self {
        Self {
            scripts: Scripts::Disabled,
            card_commands: Default::default(),
            session: Session::default(),
            root: crate::Resources::package(provider),
        }
    }

    /// 每个请求都检查协议版本，错误不包含输入正文或本机路径。
    pub fn dispatch(&mut self, protocol: u32, request: &[u8]) -> Result<Reply, Error> {
        if protocol != PROTOCOL {
            return Err(Error::UnsupportedVersion);
        }
        if request.len() > 1_048_576 {
            return Err(Error::InvalidRequest);
        }
        let cmd = serde_json::from_slice(request).map_err(|_| Error::InvalidRequest)?;
        let mut reply = match cmd {
            Request::LoadChapter {
                html,
                view,
                chapter,
                units,
                entry,
            } => self.load_chapter(&html, view.checked()?, chapter, units, entry),
            Request::PagePick {
                version,
                page,
                origin,
                focus,
            } => self.page_pick(version, page, origin, focus),
            Request::NativePage { version, target } => self.native_page(version, target),
            Request::FlowSelect {
                version,
                origin,
                focus,
            } => self.flow_select(version, origin, focus),
            Request::ChapterExtent { version } => self.chapter_extent(version),
            Request::ReadingNodes { version, visible } => self.reading_nodes(version, visible),
            Request::ReadingLink {
                version,
                path,
                page,
                visible,
            } => self.reading_link(version, &path, page, visible),
            Request::ReadingWindow { version, visible } => self.reading_window(version, visible),
            Request::FirstVisibleUnit { version } => self.first_visible_unit(version),
            Request::ChapterPoints { version, offsets } => self.chapter_points(version, &offsets),
            Request::RestoreProgress {
                version,
                chapter,
                norm,
            } => self.restore_progress(version, &chapter, norm),
            Request::RestoreAnchor { version, anchor } => self.restore_anchor(version, anchor),
            Request::Load { html, view } => {
                let reply =
                    self.session
                        .load_in(&html, self.root.clone(), view.checked()?, Self::frame)?;
                self.scripts.reset();
                Ok(reply)
            }
            Request::LoadResilient {
                frame_document,
                html,
                view,
                scripts,
                script_preloads,
            } => self.load_resilient(
                &html,
                view.checked()?,
                scripts,
                &script_preloads,
                frame_document,
            ),
            Request::LoadInteractive {
                frame_document,
                html,
                view,
                script_preloads,
            } => self.load_interactive(
                &html,
                view.checked()?,
                false,
                &script_preloads,
                frame_document,
            ),
            Request::LoadRealtime {
                html,
                view,
                script_preloads,
            } => self.load_interactive(&html, view.checked()?, true, &script_preloads, None),
            Request::Tick {
                version,
                elapsed_ms,
            } => self.tick(version, elapsed_ms),
            Request::Activate { version, x, y } => self.interact(version, x, y, None),
            Request::SetValue {
                version,
                x,
                y,
                value,
            } => self.interact(version, x, y, Some(value)),
            Request::Reflow { version, view } => {
                let view = view.checked()?;
                if matches!(self.scripts, Scripts::Running(..)) {
                    self.reflow_interactive(version, view)
                } else {
                    self.session.reflow_with(version, view, Self::frame)
                }
            }
            Request::Scroll {
                version,
                x,
                y,
                retained,
            } => {
                if matches!(self.scripts, Scripts::Running(..)) {
                    self.scroll_interactive(version, [x, y])
                } else {
                    self.session.scroll_with(version, [x, y], |snapshot| {
                        Self::scrolled(snapshot, retained.as_ref())
                    })
                }
            }
            Request::Frame { version } => Self::frame(self.session.snapshot(version)?),
            Request::Hit { version, x, y } => {
                let hit = self.session.hit(version, x, y)?;
                let s = self.session.snapshot(version)?;
                let position = hit.as_ref().and_then(|h| h.position);
                let (track, ranges) = if let Some(i) = position.and_then(|p| s.text.body.offset(p))
                {
                    (Track::Body, s.text.body.user_ranges(i))
                } else {
                    let ranges = position
                        .and_then(|p| s.text.ruby.offset(p))
                        .map(|i| s.text.ruby.user_ranges(i))
                        .unwrap_or_default();
                    (Track::Ruby, ranges)
                };
                let selected = !ranges.is_empty();
                let mut result = self.highlight(version, track, ranges, [241, 177, 37, 92])?;
                // 排除不可选片段后可能留下几段矩形，仍是一次点选。
                result.metadata["matches"] = json!(usize::from(selected));
                if let Some(point) = position.and_then(|pos| {
                    self.session
                        .document
                        .as_ref()?
                        .chapter
                        .as_ref()?
                        .at(&s.text, pos)
                }) {
                    result.metadata["anchor"] = point;
                }
                if let Some(h) = hit {
                    result.metadata["path"] = json!(h.path);
                    if matches!(self.scripts, Scripts::Running(..)) {
                        let doc = self.session.current(version)?;
                        if let Some(kind) = s
                            .layout
                            .hit_map
                            .hit_test(x, y)
                            .and_then(|id| interactive::field_kind(&doc.parsed.dom, id))
                        {
                            result.metadata["field"] = json!(kind);
                        }
                    }
                    if let Some(caret) = h.caret {
                        result.metadata["caret"] = json!({"path":caret.path,"node_index":caret.node_index,"offset":caret.offset});
                    }
                }
                Ok(result)
            }
            Request::Highlight {
                version,
                start,
                end,
                color,
            } => self.highlight(
                version,
                Track::Body,
                std::iter::once(start..end).collect(),
                color,
            ),
            Request::Search { version, query } => {
                let text = &self.session.snapshot(version)?.text.body;
                let ranges = text.find_ranges(&query);
                self.highlight(version, Track::Body, ranges, [81, 178, 235, 105])
            }
            Request::Close => {
                self.scripts.reset();
                self.session.close();
                Ok(Reply {
                    metadata: json!({"closed":true}),
                    png: vec![],
                })
            }
        }?;
        if !reply.png.is_empty() {
            self.scripts.annotate(&mut reply);
        }
        Ok(reply)
    }

    fn scrolled(s: &Snapshot, retained: Option<&Retained>) -> Result<Reply, Error> {
        let (Some(plan), Some(cache)) = (&s.scroll_plan, retained) else {
            return Self::frame(s);
        };
        if cache.generation != s.layout_revision || cache.offsets.len() > 8 {
            return Self::frame(s);
        }
        let [x, y] = s.layout.script_geometry.viewport_scroll;
        let [w, h] = s.frame.viewport;
        // 在可复用图像里选择覆盖面积最大的一个。斜向滚动需要两条补片，先走完整帧。
        let mut best = None;
        let mut min_area = w * h;
        for (index, [cx, cy]) in cache.offsets.iter().copied().enumerate() {
            let (dx, dy) = (cx - x, cy - y);
            if !dx.is_finite() || !dy.is_finite() || (dx != 0. && dy != 0.) {
                continue;
            }
            let strip = if dy == 0. {
                [if dx < 0. { w + dx } else { 0. }, 0., dx.abs(), h]
            } else {
                [0., if dy < 0. { h + dy } else { 0. }, w, dy.abs()]
            };
            let area = strip[2] * strip[3];
            if area < min_area {
                min_area = area;
                best = Some((index, dx, dy, strip));
            }
        }
        let Some((index, dx, dy, strip)) = best else {
            return Self::frame(s);
        };
        let png = if dx == 0. && dy == 0. {
            Vec::new()
        } else {
            let Some(part) = plan.strip(&s.frame, strip) else {
                return Self::frame(s);
            };
            s.rasters
                .rasterize(&part, &s.fonts)
                .map_err(Error::Render)?
                .encode_png()
                .map_err(|e| Error::Render(e.to_string()))?
        };
        let dpr = s.frame.dpr;
        let mut metadata = s.metadata();
        metadata["reuse"] =
            json!({"index":index,"delta":[dx*dpr,dy*dpr],"strip":strip.map(|v|v*dpr)});
        Ok(Reply { metadata, png })
    }

    fn frame(s: &Snapshot) -> Result<Reply, Error> {
        Ok(Reply {
            metadata: s.metadata(),
            png: s.png()?,
        })
    }

    fn highlight(
        &self,
        v: Version,
        track: Track,
        ranges: Vec<Range<usize>>,
        color: [u8; 4],
    ) -> Result<Reply, Error> {
        let count = ranges.len();
        let overlay = self.session.overlay_commands(
            v,
            &[Highlight {
                track,
                ranges,
                color,
            }],
        )?;
        Ok(Reply {
            metadata: json!({"document":v.document,"revision":v.revision,"overlay":overlay,"matches":count}),
            png: vec![],
        })
    }
}
