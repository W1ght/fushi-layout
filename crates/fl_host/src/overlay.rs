//! 宿主高亮使用和命中测试相同的视口 CSS 坐标，不进入样式级联和正文布局。
use crate::{Error, Session, Version};
use fl_engine::fragments::Rect;
use fl_engine::frame::{Clip, Command, Frame};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Body,
    Ruby,
}

/// 同类范围共享一次透明度合成。列表顺序从底到顶，支持搜索、朗读、制卡和选区同时显示。
#[derive(Clone, Debug)]
pub struct Highlight {
    pub track: Track,
    pub ranges: Vec<Range<usize>>,
    /// 直通 RGBA8。所有范围的起止偏移都必须在字素边界。
    pub color: [u8; 4],
}

impl Session {
    /// 只生成覆盖层，供保留正文帧的绘制端单独刷新。
    pub fn overlay_commands(
        &self,
        version: Version,
        layers: &[Highlight],
    ) -> Result<Vec<Command>, Error> {
        let snapshot = self.snapshot(version)?;
        let mut commands = Vec::new();
        for layer in layers {
            let text = match layer.track {
                Track::Body => &snapshot.text.body,
                Track::Ruby => &snapshot.text.ruby,
            };
            let [r, g, b, a] = layer.color;
            let start = commands.len();
            for range in &layer.ranges {
                let rects = text.rects(range.clone()).ok_or(Error::InvalidRange)?;
                for rect in rects {
                    if a == 0 || rect.width <= 0. || rect.height <= 0. {
                        continue;
                    }
                    if start == commands.len() {
                        commands.push(Command::Push {
                            opacity: f64::from(a) / 255.,
                            clip: Some(Clip {
                                rect: Rect {
                                    x: 0.,
                                    y: 0.,
                                    width: snapshot.view.width,
                                    height: snapshot.view.height,
                                },
                                radii: [[0.; 2]; 4],
                                transform: None,
                            }),
                            fold: false,
                            transformed: false,
                        });
                    }
                    commands.push(Command::Box {
                        rect: Rect {
                            x: rect.x,
                            y: rect.y,
                            width: rect.width,
                            height: rect.height,
                        },
                        radii: [[0.; 2]; 4],
                        widths: None,
                        color: [r, g, b, 255],
                        bleed: None,
                        transformed: false,
                        source: None,
                    });
                }
            }
            if commands.len() > start {
                commands.push(Command::Pop);
            }
        }
        Ok(commands)
    }

    /// 对仅支持整帧的宿主，在副本上追加高亮。移除所有高亮即可还原原始帧。
    pub fn highlighted_frame(
        &self,
        version: Version,
        layers: &[Highlight],
    ) -> Result<Frame, Error> {
        let extra = self.overlay_commands(version, layers)?;
        let mut frame = self.snapshot(version)?.frame.clone();
        frame.commands.extend(extra);
        Ok(frame)
    }
}
