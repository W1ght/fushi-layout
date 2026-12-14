//! 绝对定位独立于正常流。按树序先完成祖先的尺寸与坐标，再以其内边距盒为包含块。
//! 所有偏移均在视觉变换前应用，避免试排或父级外边距折叠将脱流元素重复移动。
use super::{
    snap_layout_unit, Direction, Display, LayoutContext, NodeId, NodeKind, Rect, WritingMode,
};
use crate::style::{ComputedStyle, Position};

fn inset_rect(r: Rect, [t, rgt, b, l]: [f64; 4]) -> Rect {
    Rect {
        x: r.x + l,
        y: r.y + t,
        width: (r.width - l - rgt).max(0.),
        height: (r.height - t - b).max(0.),
    }
}

fn axis_start(mode: WritingMode, dir: Direction) -> (bool, bool) {
    match mode {
        WritingMode::HorizontalTb => (dir == Direction::Rtl, false),
        WritingMode::VerticalRl => (true, dir == Direction::Rtl),
        WritingMode::VerticalLr => (false, dir == Direction::Rtl),
    }
}

fn offsets(style: &ComputedStyle, cb: Rect) -> [Option<f64>; 4] {
    std::array::from_fn(|i| {
        let axis = if i % 2 == 0 { cb.height } else { cb.width };
        style.inset[i]
            .as_ref()
            .map(|v| (v.resolve(Some(axis)) * 64.).trunc() / 64.)
    })
}

/// 按包含块起始边处理过约束，未指定两边时采用正常流中的静态位置。
struct Axis {
    origin: f64,
    available: f64,
    size: f64,
    offsets: [Option<f64>; 2],
    margins: [f64; 2],
    auto: [bool; 2],
    reversed: bool,
    fallback: f64,
}

impl Axis {
    fn place(self) -> f64 {
        let [a, b] = self.offsets;
        let [m, n] = self.margins;
        let end = self.origin + self.available - self.size;
        match (a, b) {
            (None, None) => self.fallback,
            (Some(x), None) => self.origin + x + m,
            (None, Some(y)) => end - y - n,
            (Some(x), Some(y)) => {
                let extra = self.available - x - y - m - n - self.size;
                let shift = match self.auto {
                    [true, true] if extra >= 0. => extra / 2.,
                    [true, false] => extra,
                    [false, true] => 0.,
                    _ if self.reversed => extra,
                    _ => 0.,
                };
                self.origin + x + m + shift
            }
        }
    }
}

impl LayoutContext<'_> {
    pub(super) fn is_out_of_flow(&self, id: NodeId) -> bool {
        self.styles
            .get(&id)
            .is_some_and(|s| s.position.out_of_flow() && s.display != Display::Contents)
    }

    fn padding_box(&self, id: NodeId) -> Rect {
        inset_rect(
            self.box_rects.get(&id).copied().unwrap_or_default(),
            self.style(id).border_width,
        )
    }

    fn content_box(&self, id: NodeId) -> Rect {
        inset_rect(self.padding_box(id), self.style(id).padding)
    }

    fn move_positioned(&mut self, id: NodeId, dx: f64, dy: f64) {
        if dx != 0. {
            self.shift_subtree_x(id, dx);
        }
        if dy != 0. {
            self.shift_subtree_y(id, dy);
        }
    }

    pub(super) fn position_descendants(&mut self, root: NodeId) {
        self.position_children(root, root, None, None);
    }

    fn position_children(
        &mut self,
        id: NodeId,
        parent: NodeId,
        absolute: Option<NodeId>,
        fixed: Option<NodeId>,
    ) {
        let style = self.style(id);
        if style.display == Display::None {
            return;
        }
        let has_box = style.display != Display::Contents;
        let parent = if has_box { id } else { parent };
        let transformed = has_box && !style.transforms.is_empty();
        let absolute = if (has_box && style.position != Position::Static) || transformed {
            Some(id)
        } else {
            absolute
        };
        let fixed = if transformed { Some(id) } else { fixed };
        let children = self.dom.node(id).children.clone();
        for c in children {
            if !matches!(&self.dom.node(c).kind, NodeKind::Element { .. })
                || self.style(c).display == Display::None
            {
                continue;
            }
            if self.is_out_of_flow(c) {
                let cb = if self.style(c).position == Position::Fixed {
                    fixed
                } else {
                    absolute
                };
                self.place_absolute(c, parent, cb);
            }
        }
        // 相对定位保留原布局槽，流内后继的静态位置先于相对偏移计算。
        for &c in &self.dom.node(id).children {
            if self.styles.get(&c).is_some_and(|s| {
                s.position == Position::Relative
                    && !matches!(s.display, Display::None | Display::Contents)
            }) {
                let [t, r, b, l] = offsets(self.style(c), self.content_box(parent));
                let ps = self.style(parent);
                let (rx, ry) = axis_start(ps.writing_mode, ps.direction);
                let shift = |start: Option<f64>, end: Option<f64>, rev: bool| {
                    if rev && end.is_some() {
                        -end.unwrap_or(0.)
                    } else {
                        start.unwrap_or_else(|| -end.unwrap_or(0.))
                    }
                };
                self.move_positioned(c, shift(l, r, rx), shift(t, b, ry));
            }
        }
        // 先放置直属子盒及相对偏移，再布局后代；固定定位不继承相对定位祖先的位移。
        for &child in &self.dom.node(id).children {
            if self.dom.tag_name(child).is_some() {
                self.position_children(child, parent, absolute, fixed);
            }
        }
    }

    fn static_origin(&self, id: NodeId, parent: NodeId, rect: Rect) -> (f64, f64) {
        let style = self.style(id);
        let ps = self.style(parent);
        let content = self.content_box(parent);
        let (right, bottom) = axis_start(ps.writing_mode, ps.direction);
        let [mt, mr, mb, ml] = style.margin;
        let mut x = if right {
            content.x + content.width - rect.width - mr
        } else {
            content.x + ml
        };
        let mut y = if bottom {
            content.y + content.height - rect.height - mb
        } else {
            content.y + mt
        };
        let inline = matches!(
            style.display,
            Display::Inline | Display::InlineFlex | Display::InlineBlock
        );
        // 行内盒的 y 为字体盒上沿；脱流子盒的假想行起点还需扣除半行距。
        if inline && ps.display == Display::Inline && ps.writing_mode == WritingMode::HorizontalTb {
            let m = self.resolve_font_metrics(ps);
            y -= ((self.resolve_line_height(ps) - m.ascent - m.descent) / 2.).floor();
        }
        // 前面的流内块占据块轴空间；前面的文字只移动行内锚点。
        let siblings = &self
            .dom
            .node(self.dom.node(id).parent.unwrap_or(parent))
            .children;
        for &sibling in siblings {
            if sibling == id {
                break;
            }
            if self.is_out_of_flow(sibling) {
                continue;
            }
            if let Some(r) = self.box_rects.get(&sibling) {
                if self.is_block_level(sibling) {
                    let margins = self.style(sibling).margin;
                    match ps.writing_mode {
                        WritingMode::HorizontalTb => y = r.y + r.height + margins[2] + mt,
                        WritingMode::VerticalRl => x = r.x - margins[3] - rect.width - mr,
                        WritingMode::VerticalLr => x = r.x + r.width + margins[1] + ml,
                    }
                } else if inline && r.width > 0. {
                    x = if right {
                        r.x - rect.width - mr
                    } else {
                        r.x + r.width + ml
                    };
                }
            } else if let Some(r) = self
                .text_clusters
                .get(&sibling)
                .and_then(|tc| tc.rects.iter().flatten().next_back())
            {
                if inline && ps.writing_mode == WritingMode::HorizontalTb {
                    x = if right {
                        r.x - rect.width - mr
                    } else {
                        r.x + r.width + ml
                    };
                }
            }
        }
        (x, y)
    }

    fn place_absolute(&mut self, id: NodeId, parent: NodeId, container: Option<NodeId>) {
        let cb = container.map(|c| self.padding_box(c)).unwrap_or(Rect {
            x: 0.,
            y: 0.,
            width: self.viewport_width,
            height: self.viewport_height,
        });
        let (rx, ry) = container
            .map(|c| axis_start(self.style(c).writing_mode, self.style(c).direction))
            .unwrap_or_default();
        let s = self.style(id).clone();
        let [t, r, b, l] = offsets(&s, cb);
        let [mt, mr, mb, ml] = s.margin;
        let [at, ar, ab, al] = s.margin_auto;
        let hp = s.padding[1] + s.padding[3] + s.border_width[1] + s.border_width[3];
        let vp = s.padding[0] + s.padding[2] + s.border_width[0] + s.border_width[2];
        // 绝对定位表格的 auto 尺寸仍按表格内在尺寸求解，不因双侧偏移而拉伸。
        let table = s.table.role == crate::style::TableRole::Table;
        let replaced = crate::images::is_replaced(self.dom.tag_name(id));
        let width = self
            .resolve_length_raw(s.width, Some(cb.width))
            .map(|w| Self::to_content_size(w, hp, s.box_sizing))
            .or_else(|| {
                if replaced {
                    return None;
                }
                if s.width_max_content {
                    return Some(self.intrinsic_widths(id).1);
                }
                let avail = (cb.width - ml - mr - hp - l.unwrap_or(0.) - r.unwrap_or(0.)).max(0.);
                // aspect-ratio（Blink ComputeOofInlineDimensions）：块尺寸确定时按 fit-content 取比例
                // 换算值；上下偏移都给定时，单侧行内偏移的 fit-content 以拉伸后的高度换算。
                let inset_block = match (t, b, s.height) {
                    (Some(t), Some(b), crate::style::LengthOrAuto::Auto) => {
                        let border = (cb.height - t - b - mt - mb).max(vp);
                        Some(self.clamp_content_height(border - vp, &s, Some(cb.height), vp) + vp)
                    }
                    _ => None,
                };
                if let Some(w) = self.aspect_auto_width(
                    id,
                    &s,
                    cb.width,
                    cb.width - l.unwrap_or(0.) - r.unwrap_or(0.),
                    !table && l.is_some() && r.is_some(),
                    inset_block,
                ) {
                    return Some(w);
                }
                if !table && l.is_some() && r.is_some() {
                    return Some(avail);
                }
                if s.writing_mode != WritingMode::HorizontalTb {
                    return None;
                }
                let (mn, mx) = self.intrinsic_widths(id);
                Some(mx.min(mn.max(avail)))
            });
        let height = self
            .resolve_length_raw(s.height, Some(cb.height))
            .map(|h| Self::to_content_size(h, vp, s.box_sizing))
            .or_else(|| {
                // 有比例的盒在 height: auto 时由宽度换算，不随上下偏移拉伸。
                if replaced || table || self.aspect_applies(id, &s) {
                    None
                } else {
                    Some((cb.height - mt - mb - vp - t? - b?).max(0.))
                }
            });
        if let Some(w) = width {
            self.width_override
                .insert(id, self.clamp_content_width(w, &s, cb.width, hp));
        }
        if let Some(h) = height {
            self.height_override
                .insert(id, self.clamp_content_height(h, &s, Some(cb.height), vp));
        }
        self.layout_block(id, 0., 0., cb.width, true);
        self.width_override.remove(&id);
        self.height_override.remove(&id);
        let Some(rect) = self.box_rects.get(&id).copied() else {
            return;
        };
        let (x, y) = self.static_origin(id, parent, rect);
        let left = Axis {
            origin: cb.x,
            available: cb.width,
            size: rect.width,
            offsets: [l, r],
            margins: [ml, mr],
            auto: [al, ar],
            reversed: rx,
            fallback: x,
        }
        .place();
        let top = Axis {
            origin: cb.y,
            available: cb.height,
            size: rect.height,
            offsets: [t, b],
            margins: [mt, mb],
            auto: [at, ab],
            reversed: ry,
            fallback: y,
        }
        .place();
        self.move_positioned(
            id,
            snap_layout_unit(left) - rect.x,
            snap_layout_unit(top) - rect.y,
        );
    }
}
