//! 横排注音行与分栏定位。
use super::*;

impl<'a> LayoutContext<'a> {
    /// 排布包含 `<ruby>` 列的水平行（依次处理普通文本片段与 Ruby 列并支持 overhang）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_single_line_with_ruby(
        &mut self,
        line_items: &[InlineItem],
        para: ParagraphContext<'_>,
        container_id: NodeId,
        container_style: &ComputedStyle,
        origin_x: f64,
        geom: LineGeom,
        max_width: f64,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> (f64, f64) {
        let line_width = self.measure_line_inline_size(line_items, false, para);
        let tab_distances = self.line_tab_distances(line_items, para, false);
        let start_x = compute_horizontal_start_x(
            origin_x,
            max_width,
            line_width,
            container_style.text_align,
            container_style.direction,
        );

        let mut cursor_x = start_x;
        let mut i: usize = 0;
        while i < line_items.len() {
            if tab_stops::is_preserved_tab(&line_items[i]) {
                // 制表符独立成项，按制表位前进，不绘制字形。
                let run = RubyRun {
                    advances: vec![ceil_layout_unit(tab_distances[i])],
                    ..Default::default()
                };
                let end = self.place_ruby_run(
                    &line_items[i..i + 1],
                    &run,
                    cursor_x,
                    geom.baseline,
                    false,
                    inline_elem_bounds,
                );
                cursor_x = ceil_layout_unit(end);
                i += 1;
                continue;
            }
            match &line_items[i].payload {
                InlinePayload::Text { .. } => {
                    let start = i;
                    while i < line_items.len()
                        && line_items[i].is_plain_text()
                        && !tab_stops::is_preserved_tab(&line_items[i])
                    {
                        i += 1;
                    }
                    let slice = &line_items[start..i];
                    let run = self.shape_ruby_run(slice, false);
                    let end = self.place_ruby_run(
                        slice,
                        &run,
                        cursor_x,
                        geom.baseline,
                        false,
                        inline_elem_bounds,
                    );
                    cursor_x = ceil_layout_unit(end);
                }
                InlinePayload::RubyColumn { .. } => {
                    let m = self.measure_ruby_column(line_items, i, false, para.after);
                    let metrics = self.resolve_font_metrics(self.style(line_items[i].owner_elem));
                    self.place_ruby_column_horizontal(
                        &line_items[i],
                        &m,
                        cursor_x,
                        geom,
                        metrics,
                        inline_elem_bounds,
                    );
                    cursor_x = snap_layout_unit(cursor_x + m.advance);
                    i += 1;
                }
                InlinePayload::ListMarker { width } => {
                    cursor_x = snap_layout_unit(cursor_x + *width);
                    i += 1;
                }
                InlinePayload::ForcedBreak { .. } => {
                    self.place_horizontal_break(
                        line_items,
                        i,
                        container_id,
                        container_style,
                        geom,
                        cursor_x,
                    );
                    i += 1;
                }
                InlinePayload::TextCombine { .. } | InlinePayload::Atomic { .. } => {
                    i += 1;
                }
            }
        }
        (start_x, cursor_x)
    }

    /// `<ruby>` 在本柱内的行内起点与尺寸（`cursor` 为扣除探出前的柱起点）。
    ///
    /// Blink 只在需要时为行内盒生成盒片段；被裁剪（culled）的行内盒的 `getClientRects`
    /// 是其后代片段的并集，注音不在其中，于是取基文片段（含均分内缩、探出后的位置）。
    /// 有盒片段时，起止由首尾 `RubyLinePlaceholder` 的探出边距决定，即扣除首尾探出量。
    pub(super) fn ruby_inline_span(
        &self,
        ruby: NodeId,
        cursor: f64,
        m: &MeasuredRuby,
    ) -> (f64, f64) {
        if m.base.advances.is_empty() || self.inline_has_box_fragment(ruby) {
            (cursor, m.advance)
        } else {
            (
                cursor - m.start_overhang,
                m.base.advances.iter().sum::<f64>(),
            )
        }
    }

    /// 行内盒（`<ruby>` 与包着它的 `<span>` 等）是否生成自己的盒片段，对齐 Blink
    /// `LayoutInline::ComputeInitialShouldCreateBoxFragment` 与
    /// `InlineItemsBuilder::BoxInfo::ShouldCreateBoxFragmentForChild`：自身有背景、边框、
    /// 内外边距或定位 / 变换时生成；子行内盒（`rt`、`rb`、`ruby` 等）有外边距、`vertical-align`
    /// 不是 `baseline`、或字体高度（主字体 ascent + descent）与父盒不同时，父盒同样生成；
    /// 直接含原子行内盒时也生成。默认样式下 `rt` 是 50% 字号，字体高度不同，所以 ruby 通常
    /// 都有盒片段；`rt { font-size: 100% }` 且字体相同的 ruby 被裁剪。
    pub(super) fn inline_has_box_fragment(&self, elem: NodeId) -> bool {
        let style = self.style(elem);
        let any = |v: &[f64; 4]| v.iter().any(|x| *x != 0.0);
        if style.background_color[3] != 0
            || any(&style.border_width)
            || any(&style.padding)
            || any(&style.margin)
            || style.position != crate::style::Position::Static
            || !style.transforms.is_empty()
        {
            return true;
        }
        let height = |s: &ComputedStyle| {
            let metrics = self.resolve_font_metrics(s);
            (metrics.ascent, metrics.descent)
        };
        let own = height(style);
        self.dom.node(elem).children.iter().any(|&child| {
            if self.dom.tag_name(child).is_none() || self.is_out_of_flow(child) {
                return false;
            }
            let cs = self.style(child);
            match cs.display {
                Display::None | Display::Contents => false,
                Display::Inline | Display::Ruby | Display::RubyText => {
                    let shifted = cs.baseline_shift != 0.0
                        || cs.align_middle
                        || cs.align_top
                        || cs.align_bottom
                        || cs.align_text_bottom;
                    any(&cs.margin) || shifted || height(cs) != own
                }
                _ => true,
            }
        })
    }

    /// 把 ruby 柱登记到外层行内盒，向上到最近的非行内祖先为止。
    ///
    /// 有盒片段的祖先取自身字体高度、行内跨度同 `rect`（`<ruby>` 的矩形）。被裁剪的祖先按
    /// Blink `LayoutInline::QuadsForSelfInternal` 取其后代片段的并集
    /// （`InlineCursor::CulledInlineTraversal`）：子行内盒有盒片段时取该片段，被裁剪时再下探到
    /// 孙辈，所以被裁剪的 ruby 的注音片段也在其中。只有 `<ruby>` 自己排除子 `<rt>`
    /// （`IsInChildRubyText`），`descendants` 为这一层的后代片段并集。
    pub(super) fn record_ruby_ancestors(
        &self,
        owner: NodeId,
        rect: Rect,
        descendants: Rect,
        baseline: Option<f64>,
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let mut contribution = descendants;
        let mut node = Some(owner);
        while let Some(id) = node {
            match self.style(id).display {
                Display::Inline => {
                    if self.inline_has_box_fragment(id) {
                        contribution = if let Some(y) = baseline {
                            let metrics = self.resolve_font_metrics(self.style(id));
                            Rect {
                                y: y - metrics.ascent,
                                height: metrics.line_height_normal,
                                ..rect
                            }
                        } else {
                            rect
                        };
                    }
                    record_inline_bound(bounds, id, contribution);
                }
                Display::Contents => {}
                _ => break,
            }
            node = self.dom.node(id).parent;
        }
    }

    /// 横排以字母基线、竖排以中央基线为原点。首字形的内缩不应改变首字素的选择范围。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place_ruby_run(
        &mut self,
        items: &[InlineItem],
        run: &RubyRun,
        start: f64,
        baseline: f64,
        vertical: bool,
        bounds: &mut BTreeMap<NodeId, Rect>,
    ) -> f64 {
        let mut pen = start;
        let mut origins = Vec::with_capacity(items.len());
        for (i, it) in items[..run.advances.len()].iter().enumerate() {
            // 相邻行内盒可以联合整形（保留字偶距），但 Blink 每个文本项的布局宽度是
            // `SnappedWidth()`（LayoutUnit 上取整），下一个文本节点从取整后的边缘起排，
            // 绘制也从这个边缘起笔。
            if !vertical && i > 0 && items[i - 1].paint_owner() != it.paint_owner() {
                pen = ceil_layout_unit(pen);
            }
            origins.push(pen + if i == 0 { run.inset } else { 0.0 });
            let a = floor_layout_unit(pen);
            pen += run.advances[i];
            let width = ceil_layout_unit(pen) - a;
            if let InlinePayload::Atomic { elem_id } = it.payload {
                // 基文里的原子盒：首项的对齐内缩在盒前（Blink `ApplyLeftAndRightExpansion`），
                // 外边距盒的基线落在基文基线上；所属行内盒按字体高度覆盖该项的行内跨度。
                if let Some(atom) = self
                    .atomic_boxes
                    .get(&elem_id)
                    .copied()
                    .filter(|_| !vertical)
                {
                    self.shift_subtree_x(elem_id, origins[i]);
                    self.shift_subtree_y(elem_id, baseline - atom.baseline);
                    let metrics = self.resolve_font_metrics(self.style(it.owner_elem));
                    let rect = Rect {
                        x: a,
                        y: baseline - metrics.ascent,
                        width,
                        height: metrics.line_height_normal,
                    };
                    self.record_ruby_ancestors(it.owner_elem, rect, rect, Some(baseline), bounds);
                }
                continue;
            }
            let InlinePayload::Text {
                text_node_id,
                cluster_idx,
                ..
            } = it.payload
            else {
                continue;
            };
            let metrics = self.resolve_font_metrics(self.style(it.owner_elem));
            let height = metrics.line_height_normal;
            let rect = if vertical {
                Rect {
                    x: baseline - height / 2.0,
                    y: a,
                    width: height,
                    height: width,
                }
            } else {
                Rect {
                    x: a,
                    y: baseline - metrics.ascent,
                    width,
                    height,
                }
            };
            if let Some(tc) = self.text_clusters.get_mut(&text_node_id) {
                tc.rects[cluster_idx].push(rect);
            }
            self.record_ruby_ancestors(
                it.owner_elem,
                rect,
                rect,
                (!vertical).then_some(baseline),
                bounds,
            );
        }

        for (sub, shaped) in &run.shaped {
            if vertical {
                self.paint_vertical_run(items, sub, shaped, baseline, start, Some(&origins));
                continue;
            }
            let mut glyphs = Vec::with_capacity(shaped.glyphs.len());
            let mut previous = None;
            let mut fragment = &items[sub.item_indices[0]];
            let mut origin = start;
            for g in &shaped.glyphs {
                if previous != Some(g.cluster_byte) {
                    let i = sub
                        .local_ranges
                        .partition_point(|&(_, end)| end <= g.cluster_byte);
                    if let Some(&idx) = sub.item_indices.get(i) {
                        if fragment.paint_owner() != items[idx].paint_owner() {
                            self.emit_ruby_glyphs(
                                fragment,
                                &shaped.font_family,
                                baseline,
                                std::mem::take(&mut glyphs),
                            );
                            fragment = &items[idx];
                        }
                        origin = origins[idx];
                    }
                    previous = Some(g.cluster_byte);
                }
                // 字素簇矩形按 LayoutUnit 量化，字形原点仍须保留整形器的分数精度。
                // 在乘设备像素比之前取整会让字形落到错误的子像素相位。
                glyphs.push(PositionedGlyph {
                    glyph_id: g.glyph_id,
                    x: origin + g.x_offset,
                    y: baseline - g.y_offset,
                    x_advance: g.x_advance,
                    y_advance: g.y_advance,
                });
                origin += g.inline_advance(false);
            }
            self.emit_ruby_glyphs(fragment, &shaped.font_family, baseline, glyphs);
        }
        pen
    }

    /// 以实际文本节点归属绘制命令，避免共享整形结果时丢失内嵌 span 的颜色和变换。
    pub(super) fn emit_ruby_glyphs(
        &mut self,
        item: &InlineItem,
        family: &str,
        baseline: f64,
        glyphs: Vec<PositionedGlyph>,
    ) {
        if glyphs.is_empty() {
            return;
        }
        let style = self.style(item.owner_elem);
        let paint_start = self.display_items.len();
        self.display_items.push_linear(
            item.paint_owner(),
            self.glyph_transform(style, family, IDENTITY),
            DisplayItem::GlyphRun {
                font_family: family.to_owned(),
                font_size: style.font_size,
                font_weight: style.font_weight,
                color: style.glyph_color(),
                baseline_y: baseline,
                glyphs,
                source: style.glyph_paint().source,
            },
        );
        self.display_items.record_horizontal(paint_start, 0.);
    }

    pub(super) fn place_ruby_column_horizontal(
        &mut self,
        item: &InlineItem,
        m: &MeasuredRuby,
        cursor_x: f64,
        geom: LineGeom,
        base_metrics: FontMetrics,
        inline_elem_bounds: &mut BTreeMap<NodeId, Rect>,
    ) {
        let InlinePayload::RubyColumn {
            ruby_elem,
            base_items,
            rt_elem,
            rt_items,
            ..
        } = &item.payload
        else {
            return;
        };

        let text_top_y = snap_layout_unit(geom.baseline - base_metrics.ascent);
        let base_h = snap_layout_unit(base_metrics.line_height_normal);
        let col_start_x = cursor_x - m.start_overhang;

        // 放置基文字素簇。
        self.place_ruby_run(
            base_items,
            &m.base,
            col_start_x,
            text_top_y + base_metrics.ascent,
            false,
            inline_elem_bounds,
        );
        // 记录 `<ruby>` 元素的行内占用框：有盒片段时为扣除 overhang 后的行内前进跨度，
        // 被裁剪时为基文片段的并集（见 `ruby_inline_span`）。
        let (ruby_start, ruby_size) = self.ruby_inline_span(*ruby_elem, cursor_x, m);
        let ruby_x0 = snap_layout_unit(ruby_start);
        let ruby_x1 = snap_layout_unit(ruby_start + ruby_size);
        let ruby_rect = Rect {
            x: ruby_x0,
            y: text_top_y,
            width: snap_layout_unit((ruby_x1 - ruby_x0).max(0.0)),
            height: base_h,
        };
        record_inline_bound(inline_elem_bounds, *ruby_elem, ruby_rect);
        // 基文末尾的空行内容器本身仍产生零宽字体盒，脱流后代在这里取得静态位置。
        if let Some(rt) = rt_elem {
            let siblings = &self.dom.node(*ruby_elem).children;
            if let Some(end) = siblings.iter().position(|id| id == rt) {
                for &child in siblings[..end].iter().rev() {
                    if self.is_out_of_flow(child) {
                        continue;
                    }
                    match &self.dom.node(child).kind {
                        NodeKind::Text(t) if t.trim().is_empty() => continue,
                        NodeKind::Element { .. }
                            if self.style(child).display == Display::Inline
                                && self
                                    .dom
                                    .node(child)
                                    .children
                                    .iter()
                                    .all(|&c| self.is_out_of_flow(c)) =>
                        {
                            let metrics = self.resolve_font_metrics(self.style(child));
                            record_inline_bound(
                                inline_elem_bounds,
                                child,
                                Rect {
                                    x: ruby_x1,
                                    y: text_top_y + base_metrics.ascent - metrics.ascent,
                                    width: 0.,
                                    height: metrics.ascent + metrics.descent,
                                },
                            );
                        }
                        _ => break,
                    }
                }
            }
        }
        // 放置 `<rt>` 盒与其注音字素簇。
        let mut rt_rect = None;
        if let Some(rt_id) = rt_elem {
            let rt_style = self.style(*rt_id).clone();
            let rt_metrics = self.resolve_font_metrics(&rt_style);
            let under = self.style(*ruby_elem).ruby_position == RubyPosition::Under;
            let (rt_y, rt_h) = if let Some(baseline) = geom.under_rt_baseline.filter(|_| under) {
                if rt_items.is_empty() {
                    (baseline, 0.0)
                } else {
                    (baseline - rt_metrics.ascent, rt_metrics.line_height_normal)
                }
            } else if !under {
                // 上置注音的 em 下沿紧贴基文 em 上沿；两者都按实际排字片段的字号合并，
                // 与行间避让（`line_annotations`）使用同一组 em 盒。
                // 同行上置注音共用一条基线（基文 em 盒与注音 em 盒分别取全行并集，见
                // `annotation_overflow`）；没有行级结果时按本柱计算。
                let baseline = geom.over_rt_baseline.unwrap_or_else(|| {
                    let base = self.ruby_run_extent(base_items, *ruby_elem);
                    let rt = self.ruby_run_extent(rt_items, *rt_id);
                    geom.baseline - base.ascent - rt.descent
                });
                if rt_items.is_empty() {
                    (baseline, 0.0)
                } else {
                    (baseline - rt_metrics.ascent, rt_metrics.line_height_normal)
                }
            } else {
                horizontal_rt_vertical_span(
                    text_top_y,
                    base_metrics,
                    rt_metrics,
                    rt_items.is_empty(),
                    under,
                )
            };
            let rt_y = snap_layout_unit(rt_y);
            let rt_h = snap_layout_unit(rt_h);
            let rt_x0 = snap_layout_unit(col_start_x);
            let rt_x1 = snap_layout_unit(col_start_x + m.col_size);
            // 断行处的注音空格在行尾和下行行首各有一个零宽光标矩形。
            for (boundary, x) in [(rt_items.first(), rt_x0), (rt_items.last(), rt_x1)] {
                if let Some(InlineItem {
                    payload:
                        InlinePayload::Text {
                            text_node_id,
                            cluster_idx,
                            is_space: true,
                            ..
                        },
                    ..
                }) = boundary
                {
                    if let Some(tc) = self.text_clusters.get_mut(text_node_id) {
                        tc.rects[*cluster_idx].push(Rect {
                            x,
                            y: rt_y,
                            width: 0.0,
                            height: rt_h,
                        });
                    }
                }
            }
            self.place_ruby_run(
                visible_ruby_text(rt_items),
                &m.rt,
                col_start_x,
                rt_y + rt_metrics.ascent,
                false,
                inline_elem_bounds,
            );
            let rect = Rect {
                x: rt_x0,
                y: rt_y,
                width: snap_layout_unit((rt_x1 - rt_x0).max(0.0)),
                height: rt_h,
            };
            record_inline_bound(inline_elem_bounds, *rt_id, rect);
            rt_rect = Some(rect);
        }
        if let Some(parent) = self.dom.node(*ruby_elem).parent {
            self.record_ruby_ancestors(
                parent,
                ruby_rect,
                self.ruby_descendant_rect(*ruby_elem, ruby_rect, rt_rect),
                Some(text_top_y + base_metrics.ascent),
                inline_elem_bounds,
            );
        }
    }

    /// 外层被裁剪的行内盒从 `<ruby>` 这一层得到的片段并集：ruby 有盒片段时只有该片段；
    /// 被裁剪时为基文片段并集（`ruby_rect`）与注音片段。
    pub(super) fn ruby_descendant_rect(
        &self,
        ruby: NodeId,
        ruby_rect: Rect,
        rt_rect: Option<Rect>,
    ) -> Rect {
        match rt_rect {
            Some(rt) if !self.inline_has_box_fragment(ruby) => union_rect(ruby_rect, rt),
            _ => ruby_rect,
        }
    }
}
