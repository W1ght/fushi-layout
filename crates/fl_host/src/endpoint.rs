//! 宿主命令与回复。传输由调用端负责。资源根由宿主在构建实例时锁定，消息不能更改。
use crate::{
    overlay::{Highlight, Track},
    semantics::Role,
    Error, Session, Snapshot, Version, View,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    ops::Range,
    path::{Path, PathBuf},
};

pub const PROTOCOL: u32 = 1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    width: f64,
    height: f64,
    dpr: f64,
    font_size: f64,
    writing_mode: String,
    theme: String,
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
            ..View::default()
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "op", rename_all = "snake_case")]
enum Request {
    Load {
        html: String,
        view: Settings,
    },
    Reflow {
        version: Version,
        view: Settings,
    },
    Scroll {
        version: Version,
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
        let entries: Vec<_> = self
            .text
            .semantics
            .iter()
            .map(|e| {
                let (role, level) = match e.role {
                    Role::Text => ("text", 0),
                    Role::Heading(n) => ("heading", n),
                    Role::Link => ("link", 0),
                    Role::Image => ("image", 0),
                };
                json!({"role":role,"level":level,"label":e.label,"path":e.path,"rect":e.bounds})
            })
            .collect();
        json!({"scroll":self.layout.script_geometry.viewport_scroll,
            "limits":self.layout.script_geometry.viewport_scroll_range,
            "semantics":entries,"document":self.version.document,"revision":self.version.revision,
            "schema":self.frame.schema,"viewport":self.frame.viewport,"dpr":self.frame.dpr})
    }

    pub fn png(&self) -> Result<Vec<u8>, Error> {
        fl_engine::rasterize(&self.frame, &self.fonts)
            .map_err(Error::Render)?
            .encode_png()
            .map_err(|e| Error::Render(e.to_string()))
    }
}

pub struct Endpoint {
    session: Session,
    root: PathBuf,
}

impl Endpoint {
    pub fn new(root: &Path) -> Result<Self, Error> {
        let root = root.canonicalize().map_err(|_| Error::InvalidRoot)?;
        if !root.is_dir() {
            return Err(Error::InvalidRoot);
        }
        Ok(Self {
            session: Session::default(),
            root,
        })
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
        match cmd {
            Request::Load { html, view } => {
                self.session
                    .load_with(&html, &self.root, view.checked()?, Self::frame)
            }
            Request::Reflow { version, view } => {
                self.session
                    .reflow_with(version, view.checked()?, Self::frame)
            }
            Request::Scroll { version, x, y } => {
                self.session.scroll_with(version, [x, y], Self::frame)
            }
            Request::Frame { version } => Self::frame(self.session.snapshot(version)?),
            Request::Hit { version, x, y } => {
                let hit = self.session.hit(version, x, y)?;
                let s = self.session.snapshot(version)?;
                let position = hit.as_ref().and_then(|h| h.position);
                let (track, range) = if let Some(range) = position
                    .and_then(|p| s.text.body.offset(p))
                    .and_then(|i| s.text.body.sentence(i))
                {
                    (Track::Body, Some(range))
                } else {
                    (
                        Track::Ruby,
                        position
                            .and_then(|p| s.text.ruby.offset(p))
                            .and_then(|i| s.text.ruby.sentence(i)),
                    )
                };
                let mut result = self.highlight(
                    version,
                    track,
                    range.into_iter().collect(),
                    [241, 177, 37, 92],
                )?;
                if let Some(h) = hit {
                    result.metadata["path"] = json!(h.path);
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
                self.session.close();
                Ok(Reply {
                    metadata: json!({"closed":true}),
                    png: vec![],
                })
            }
        }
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
