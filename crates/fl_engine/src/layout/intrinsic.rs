//! 行盒度量、原子盒与固有尺寸。
use super::*;

impl<'a> LayoutContext<'a> {
    /// Blink `InlineBoxState::ComputeTextMetrics`：主字体整数 ascent / descent，
    /// 再按 `CalculateLeadingSpace` 把 `line-height` 与字体高度之差拆成上（向下取整）下两半。
    pub(super) fn box_extent(&self, style: &ComputedStyle) -> VExtent {
        let m = self.resolve_font_metrics(style);
        let line_height = self.resolve_line_height(style);
        let leading = line_height - (m.ascent + m.descent);
        let half = (leading / 2.0).floor();
        VExtent {
            ascent: m.ascent + half,
            descent: m.descent + (leading - half),
        }
    }

    /// Blink `AccumulateUsedFonts`：回退字体按其自身 `line-height: normal` 行距加半行距。
    pub(super) fn used_font_extent(font: &LoadedFont, font_size: f64) -> VExtent {
        let m = font.metrics(font_size);
        let leading = m.line_height_normal - (m.ascent + m.descent);
        let half = (leading / 2.0).floor();
        VExtent {
            ascent: m.ascent + half,
            descent: m.descent + (leading - half),
        }
    }

    pub(super) fn x_height(&self, parent: &ComputedStyle) -> f64 {
        self.fonts
            .primary_font(&parent.font_family)
            .and_then(|font| font.rustybuzz_face(parent.font_weight))
            .and_then(|face| {
                Some(
                    f64::from(face.x_height()?) * parent.font_size / f64::from(face.units_per_em()),
                )
            })
            .unwrap_or(parent.font_size * 0.5)
    }

    /// 行内后代跟随祖先的基线整体移动；遇到行盒的块容器停止累积。
    pub(super) fn inline_shift(
        &self,
        mut owner: NodeId,
        container: NodeId,
        line: Option<LineGeom>,
    ) -> f64 {
        let mut shift = 0.;
        while owner != container {
            let Some(parent) = self.dom.node(owner).parent else {
                break;
            };
            let style = self.style(owner);
            // bottom 对齐的是行框底部，不是父字体的墨迹底部。先合并普通基线，
            // 完成行高计算后再用该行的实际 descent 定位字形与祖先片段。
            if style.align_bottom {
                let descent = line.map_or_else(
                    || self.box_extent(self.style(container)).descent,
                    |g| g.bottom - g.baseline,
                );
                return shift + self.box_extent(style).descent - descent;
            }
            // top 与 bottom 对称（Blink `InlineBoxState` 的 kTop：行高确定后把盒的 ascent
            // 顶到行框顶部）：盒顶与行框顶对齐，不随祖先基线移动。
            if style.align_top {
                let ascent = line.map_or_else(
                    || self.box_extent(self.style(container)).ascent,
                    |g| g.baseline - g.top,
                );
                return shift + ascent - self.box_extent(style).ascent;
            }
            shift += if style.align_middle {
                // CSS 2.1 §10.8.1：普通行内元素按行高盒中点与父基线上半个 x-height 对齐。
                let extent = self.box_extent(style);
                snap_layout_unit(
                    (self.x_height(self.style(parent)) - extent.ascent + extent.descent) / 2.,
                )
            } else if style.align_text_bottom {
                // 行内后代的原子盒可以使该元素的基线以下范围超过自身文字行距。
                let mut descent = self.box_extent(style).descent;
                for child in &self.dom.node(owner).children {
                    if let Some(atom) = self.atomic_boxes.get(child) {
                        descent = descent.max(atom.margin_height - atom.baseline);
                    }
                }
                descent - self.resolve_font_metrics(self.style(parent)).descent
            } else if style.align_text_top {
                // Blink `kTextTop`：盒的 ascent（含半行距，行内后代的原子盒可撑高）
                // 对齐父元素主字体的上缘，与 text-bottom 对称。
                let mut ascent = self.box_extent(style).ascent;
                for child in &self.dom.node(owner).children {
                    if let Some(atom) = self.atomic_boxes.get(child) {
                        ascent = ascent.max(atom.baseline);
                    }
                }
                self.resolve_font_metrics(self.style(parent)).ascent - ascent
            } else {
                style.baseline_shift
            };
            owner = parent;
        }
        shift
    }

    /// 单个字号的 em 盒：字体度量已按 1em 归一化，末像素下标加一后再限定在字体框内。
    pub(super) fn ruby_em_box(&self, style: &ComputedStyle) -> VExtent {
        let m = self.resolve_font_metrics(style);
        VExtent {
            ascent: (m.typo_ascent + 1.0).min(m.ascent),
            descent: (m.typo_descent + 1.0).min(m.descent),
        }
    }

    /// 由实际排字的行内片段决定基文或注音的 em 边界，避免把仅用来包裹小字的外层字号
    /// 也计入；没有文字片段时退回 `fallback`（`<ruby>` 或 `<rt>` 本身）的字号。
    pub(super) fn ruby_run_extent(&self, items: &[InlineItem], fallback: NodeId) -> VExtent {
        let mut owners = items
            .iter()
            .filter(|it| it.is_plain_text())
            .map(|it| it.owner_elem);
        let mut last = owners.next().unwrap_or(fallback);
        let mut extent = self.ruby_em_box(self.style(last));
        for owner in owners {
            if owner != last {
                extent.unite(self.ruby_em_box(self.style(owner)));
                last = owner;
            }
        }
        extent
    }

    /// 把 `owner` 到容器（不含）之间每个行内盒的度量并入行盒。
    pub(super) fn unite_inline_ancestors(
        &self,
        owner: NodeId,
        container_id: NodeId,
        seen: &mut BTreeSet<NodeId>,
        ext: &mut VExtent,
    ) {
        let mut cur = Some(owner);
        while let Some(e) = cur {
            if e == container_id {
                break;
            }
            if seen.insert(e) {
                let mut metrics = self.box_extent(self.style(e));
                let shift = self.inline_shift(e, container_id, None);
                metrics.ascent += shift;
                metrics.descent -= shift;
                ext.unite(metrics);
            }
            cur = self.dom.node(e).parent;
        }
    }

    /// 一行的基线上 / 下高度（行盒高度 = ascent + descent）。
    pub(super) fn line_extent(
        &self,
        line_items: &[InlineItem],
        container_id: NodeId,
        container_style: &ComputedStyle,
        hyphen_owner: Option<NodeId>,
    ) -> VExtent {
        // 行高 quirk（quirks / limited-quirks）下根盒与空行内盒不预放支柱，见 line_height_quirk.rs。
        let mut struts =
            line_height_quirk::LineStruts::new(self.mode.in_line_height_quirks(), line_items);
        let mut ext = self.initial_line_extent(&mut struts, container_id, container_style);
        let mut top_height: f64 = 0.;
        let mut bottom_height: f64 = 0.;
        let mut used: BTreeSet<(NodeId, String)> = BTreeSet::new();
        for it in line_items {
            if !self.unite_line_item_struts(
                &mut struts,
                it,
                container_id,
                container_style,
                &mut ext,
            ) {
                continue;
            }
            match &it.payload {
                InlinePayload::Atomic { elem_id } => {
                    if let Some(a) = self.atomic_boxes.get(elem_id) {
                        if self.style(*elem_id).align_top {
                            top_height = top_height.max(a.margin_height);
                            continue;
                        }
                        if self.style(*elem_id).align_bottom {
                            bottom_height = bottom_height.max(a.margin_height);
                            continue;
                        }
                        // 原子盒随所在行内盒的基线偏移（Blink 在父盒 `ApplyBaselineShift` 时
                        // 把子片段一并移动），按偏移后的位置计入行盒。
                        let owner = self.dom.node(*elem_id).parent.unwrap_or(container_id);
                        let shift = self.inline_shift(owner, container_id, None);
                        ext.unite(VExtent {
                            ascent: a.baseline + shift,
                            descent: a.margin_height - a.baseline - shift,
                        });
                    }
                }
                InlinePayload::Text { is_space, .. } => {
                    let style = self.style(it.owner_elem);
                    if *is_space || it.shaped_text.is_empty() {
                        continue;
                    }
                    if style.line_height != LineHeight::Normal {
                        continue;
                    }
                    let primary = self.fonts.primary_font(&style.font_family);
                    if let Some(f) =
                        pick_font_for_cluster(self.fonts, &style.font_family, &it.shaped_text)
                    {
                        let is_primary = primary.is_some_and(|p| p.family == f.family);
                        if !is_primary && used.insert((it.owner_elem, f.family.clone())) {
                            ext.unite(Self::used_font_extent(f, style.font_size));
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(owner) = hyphen_owner {
            self.unite_item_struts(
                &mut struts,
                owner,
                container_id,
                container_style,
                StrutSource::Text,
                &mut ext,
            );
        }
        let mut ext = Self::finish_line_extent(ext);
        ext.descent = ext.descent.max(top_height - ext.ascent);
        ext.ascent = ext.ascent.max(bottom_height - ext.descent);
        ext
    }

    /// 先把行内的 `inline-block` 原子盒在原点排版一遍，得到外边距盒尺寸与基线。
    pub(super) fn measure_atomics(&mut self, items: &[InlineItem], avail_width: f64) {
        // 原子行内盒内部是独立格式化上下文，不得改写外层行盒待借用的注解空白。
        let saved_annot = (
            self.horizontal_annotation_space,
            self.horizontal_annotation_end,
        );
        for it in items {
            match &it.payload {
                InlinePayload::Atomic { elem_id } => self.layout_atomic(*elem_id, avail_width),
                // ruby 基文里的原子盒（含按原子盒处理的块）。
                InlinePayload::RubyColumn { base_items, .. } => {
                    for base in base_items {
                        if let InlinePayload::Atomic { elem_id } = base.payload {
                            self.layout_atomic(elem_id, avail_width);
                        }
                    }
                }
                _ => {}
            }
        }
        (
            self.horizontal_annotation_space,
            self.horizontal_annotation_end,
        ) = saved_annot;
    }

    /// 原子行内盒（`inline-block` / `inline-flex` / `<svg>`）：宽度 `auto` 时按 CSS 2.1 §10.3.9 收缩适应
    /// `min(max(min-content, 可用宽), max-content)`，并建立独立块/弹性格式化上下文。
    pub(super) fn layout_atomic(&mut self, elem: NodeId, avail_width: f64) {
        let style = self.style(elem).clone();
        let [mt, mr, mb, ml] = style.margin;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        if style.display == Display::Inline && !crate::images::is_replaced(self.dom.tag_name(elem))
        {
            let metrics = self.resolve_font_metrics(&style);
            let ext = self.box_extent(&style);
            let [pt, _, pb, _] = style.padding;
            let [bt, _, bb, _] = style.border_width;
            self.box_rects.insert(
                elem,
                Rect {
                    x: ml,
                    y: ext.ascent - metrics.ascent - pt - bt,
                    width: hp,
                    height: metrics.ascent + metrics.descent + pt + pb + bt + bb,
                },
            );
            self.atomic_boxes.insert(
                elem,
                AtomicBox {
                    margin_width: ml + hp + mr,
                    margin_height: ext.ascent + ext.descent,
                    baseline: ext.ascent,
                },
            );
            return;
        }
        // 替换元素直接按包含块布局。预先覆盖宽度会重复计算约束，并破坏双 auto 的固有比例。
        let res = if crate::images::is_replaced(self.dom.tag_name(elem)) {
            self.layout_block(elem, 0., mt, avail_width, true)
        } else {
            let raw = match self.resolve_length_raw(style.width, Some(avail_width)) {
                Some(v) => Self::to_content_size(v, hp, style.box_sizing),
                None => match self.aspect_auto_width(
                    elem,
                    &style,
                    InlineSpace::fit_content(avail_width),
                ) {
                    Some(w) => w,
                    None => {
                        let (min_c, max_c) = self.intrinsic_widths(elem);
                        let avail_content = (avail_width - ml - mr - hp).max(0.0);
                        max_c.min(avail_content.max(min_c))
                    }
                },
            };
            self.prepare_size_keywords(elem);
            let intrinsic = self.size_intrinsic.get(&elem).copied();
            let content_w = self.clamp_content_width_with(raw, &style, avail_width, hp, intrinsic);
            // 竖排行内块的物理宽度是块尺寸：width 为 auto 时须由列内容决定，不能预先覆盖。
            let set_width_override = !style.writing_mode.is_vertical()
                || self
                    .resolve_length_raw(style.width, Some(avail_width))
                    .is_some();
            if set_width_override {
                self.width_override.insert(elem, content_w);
            }
            let containing = if style.vertical_padding.iter().any(Option::is_some) {
                avail_width
            } else {
                content_w + hp + ml + mr
            };
            // 行内块的基线按 kInlineBlock 算法求（见 layout_block 的弹性 / 网格分支）。
            let saved_inline_block = std::mem::replace(&mut self.inline_block_baseline, true);
            let res = self.layout_block(elem, 0., mt, containing, true);
            self.inline_block_baseline = saved_inline_block;
            if set_width_override {
                self.width_override.remove(&elem);
            }
            res
        };
        let rect = self.box_rects.get(&elem).copied().unwrap_or_else(zero_rect);
        let margin_height = mt + rect.height + mb;
        let baseline = if style.align_text_bottom {
            // text-bottom 对齐到父元素字体的下缘，原子盒使用外边距盒的下缘。
            let parent = self
                .dom
                .node(elem)
                .parent
                .map_or(&style, |id| self.style(id));
            margin_height - self.resolve_font_metrics(parent).descent
        } else if style.align_text_top {
            // text-top 对齐到父元素字体的上缘，原子盒使用外边距盒的上缘。
            let parent = self
                .dom
                .node(elem)
                .parent
                .map_or(&style, |id| self.style(id));
            self.resolve_font_metrics(parent).ascent
        } else if style.align_middle {
            // CSS 2.1 §10.8.1：行内盒的中心对齐到父基线以上半个 x-height。
            let parent = self
                .dom
                .node(elem)
                .parent
                .map(|id| self.style(id))
                .unwrap_or(&style);
            let x_height = self.x_height(parent);
            floor_layout_unit((margin_height + x_height) * 0.5)
        } else {
            // CSS Inline 3 `baseline-source: auto`：inline-block 取末基线，其余原子行内盒
            // （inline-flex / inline-grid）取首基线（Blink
            // `PhysicalBoxFragment::UseLastBaselineForInlineBaseline` 只对块容器为真）。
            // 表单控件先按控件的基线规则（边框盒底、外边距盒底或合成的空行）。
            // 其余块流行内块：块向可滚动的滚动容器（overflow hidden / scroll / auto）按 Blink
            // `PhysicalBoxFragment::ForceInlineBaselineSynthesis` 合成到外边距盒底；clip 与
            // visible 不是滚动容器，取最后一行的基线。
            let flex_or_grid =
                style.grid.active || matches!(style.display, Display::InlineFlex | Display::Flex);
            let force_synthesis = style.display == Display::InlineBlock
                && !style.grid.active
                && crate::style::forms::scrolls_block(&style);
            self.control_baseline(&style, rect, mt, res.last_baseline)
                .unwrap_or_else(|| {
                    let inline_baseline = if flex_or_grid {
                        res.first_baseline
                    } else if force_synthesis {
                        None
                    } else {
                        res.last_baseline
                    };
                    inline_baseline.map_or(margin_height, |b| mt + b) + style.baseline_shift
                })
        };
        self.atomic_boxes.insert(
            elem,
            AtomicBox {
                margin_width: ml + rect.width + mr,
                margin_height,
                baseline,
            },
        );
    }

    /// 元素内容区的 (min-content, max-content) 宽度（CSS Sizing 3 §5）。
    /// 内在宽度本体；入口为 `overflow_layout` 中的 `intrinsic_widths`（尺寸包含、滚动条占位）。
    pub(super) fn intrinsic_widths_flow(&mut self, id: NodeId) -> (f64, f64) {
        if self.style(id).table.role == crate::style::TableRole::Table {
            return self.table_intrinsic(id);
        }
        let style = self.style(id).clone();
        // 表单控件的默认内容宽度（文本框按字宽、下拉框按最宽选项等）。
        if let Some(w) = self.control_inline_size(id) {
            return (w, w);
        }
        if crate::images::is_replaced(self.dom.tag_name(id)) {
            let w = self
                .replaced_content_size(id, &style, self.viewport_width)
                .0;
            return (w, w);
        }
        let raw_children = self.dom.node(id).children.clone();
        if self.dom.tag_name(id) == Some("details") {
            let is_open = self.dom.attr(id, "open").is_some();
            let first_summary = raw_children
                .iter()
                .copied()
                .find(|&c| self.dom.tag_name(c) == Some("summary"));
            let mut min_w: f64 = 0.0;
            let mut max_w: f64 = 0.0;
            if let Some(s) = first_summary {
                let (mn, mx) = self.outer_intrinsic_contribution(s);
                min_w = min_w.max(mn);
                max_w = max_w.max(mx);
            }
            if is_open {
                let rest: Vec<NodeId> = raw_children
                    .iter()
                    .copied()
                    .filter(|&c| Some(c) != first_summary)
                    .collect();
                let flat = self.flatten_display_contents_readonly(&rest);
                for entry in self.flow_entries(&flat) {
                    let (mn, mx) = match entry {
                        FlowEntry::Block(c) => self.outer_intrinsic_contribution(c),
                        FlowEntry::Anonymous(nodes) => self.inline_intrinsic(id, &nodes),
                    };
                    min_w = min_w.max(mn);
                    max_w = max_w.max(mx);
                }
            }
            return (min_w, max_w);
        }
        let children = self.flatten_display_contents_readonly(&raw_children);
        if style.grid.active {
            return self.intrinsic_grid(id, &style, &children);
        }
        if matches!(style.display, Display::Flex | Display::InlineFlex) {
            return self.flex_intrinsic_widths(id, &style, &children);
        }
        let has_block_child = children.iter().any(|&c| self.is_block_level(c));
        let marker_w = self.inside_marker_width(id);
        if !has_block_child {
            return self.inline_intrinsic_with_marker(id, &children, marker_w);
        }
        let mut min_w: f64 = marker_w.unwrap_or(0.0);
        let mut max_w: f64 = marker_w.unwrap_or(0.0);
        let mut first_marker = marker_w;
        // Blink `BlockLayoutAlgorithm::ComputeMinMaxSizes`：相邻的浮动（以及紧随其后的一个
        // 新格式化上下文）在 max-content 下排在同一「行」，宽度相加；clear 与普通流块另起一行。
        let (mut float_left, mut float_right): (f64, f64) = (0., 0.);
        for entry in self.flow_entries(&children) {
            let (mn, mx) = match entry {
                FlowEntry::Block(c) => {
                    first_marker = None;
                    let (float, clear) = {
                        let cs = self.style(c);
                        (cs.float, cs.clear)
                    };
                    let new_fc = self.establishes_independent_fc(c);
                    let (mn, mx) = self.outer_intrinsic_contribution(c);
                    if float != FloatSide::None || new_fc {
                        if clear != FloatSide::None {
                            max_w = max_w.max(float_left + float_right);
                        }
                        if matches!(clear, FloatSide::Left | FloatSide::Both) {
                            float_left = 0.;
                        }
                        if matches!(clear, FloatSide::Right | FloatSide::Both) {
                            float_right = 0.;
                        }
                    }
                    match float {
                        FloatSide::Left => float_left += mx.max(0.),
                        FloatSide::Right => float_right += mx.max(0.),
                        _ => {
                            let beside = if new_fc { float_left + float_right } else { 0. };
                            max_w = max_w.max(float_left + float_right).max(mx + beside);
                            float_left = 0.;
                            float_right = 0.;
                        }
                    }
                    min_w = min_w.max(mn);
                    continue;
                }
                FlowEntry::Anonymous(nodes) => {
                    max_w = max_w.max(float_left + float_right);
                    float_left = 0.;
                    float_right = 0.;
                    let (mut mn, mut mx) =
                        self.inline_intrinsic_with_marker(id, &nodes, first_marker.take());
                    // 并入行内内容的浮动（Blink `InlineNode::ComputeMinMaxSizes`）：max-content 下
                    // 与行内容排在同一行、宽度相加，min-content 取各自的 min-content。
                    let floats: Vec<NodeId> = nodes
                        .iter()
                        .copied()
                        .filter(|&n| self.is_float_box(n))
                        .collect();
                    for f in floats {
                        let (fmn, fmx) = self.outer_intrinsic_contribution(f);
                        mn = mn.max(fmn);
                        mx += fmx.max(0.);
                    }
                    (mn, mx)
                }
            };
            min_w = min_w.max(mn);
            max_w = max_w.max(mx);
        }
        (min_w, max_w.max(float_left + float_right))
    }

    /// 是否为水平父盒里 `width` 非定值的竖排正交子盒（其内在宽度要先排版求块尺寸）。
    pub(super) fn is_orthogonal_vertical_auto_width(&self, c: NodeId) -> bool {
        let cs = self.style(c);
        cs.writing_mode.is_vertical()
            && !matches!(cs.width, LengthOrAuto::Px(_))
            && self
                .dom
                .node(c)
                .parent
                .is_some_and(|p| self.style(p).writing_mode == WritingMode::HorizontalTb)
    }

    /// 子盒对父盒内在宽度的外边距盒贡献。
    pub(super) fn outer_intrinsic_contribution(&mut self, c: NodeId) -> (f64, f64) {
        let cs = self.style(c).clone();
        if cs.display == Display::None {
            return (0.0, 0.0);
        }
        let hp = cs.padding[1] + cs.padding[3] + cs.border_width[1] + cs.border_width[3];
        let mbp = cs.margin[1] + cs.margin[3] + hp;
        let (mut mn, mut mx) = match self.resolve_length_raw(cs.width, None) {
            Some(v) => {
                let w = Self::to_content_size(v, hp, cs.box_sizing);
                (w, w)
            }
            None if self.is_orthogonal_vertical_auto_width(c) => {
                // 正交盒试排得到边框盒，先换回内容尺寸，再统一应用最小 / 最大宽度。
                let w = (self.measure_orthogonal_block(c).width - hp).max(0.0);
                (w, w)
            }
            None => self.aspect_contribution_widths(c),
        };
        if let Some(max_w) =
            self.resolve_max_size_content(cs.max_width, None, hp, cs.box_sizing, None)
        {
            mn = mn.min(max_w);
            mx = mx.min(max_w);
        }
        if let Some(min_w) =
            self.resolve_min_size_content(cs.min_width, None, hp, cs.box_sizing, None)
        {
            mn = mn.max(min_w);
            mx = mx.max(min_w);
        }
        (mn + mbp, mx + mbp)
    }

    /// 行内内容的 (min-content, max-content)：分别在 0 宽与无限宽下断行取最宽行。
    pub(super) fn inline_intrinsic(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
    ) -> (f64, f64) {
        self.inline_intrinsic_with_marker(container_id, children, None)
    }

    pub(super) fn inline_intrinsic_with_marker(
        &mut self,
        container_id: NodeId,
        children: &[NodeId],
        marker_width: Option<f64>,
    ) -> (f64, f64) {
        let container_style = self.style(container_id).clone();
        let mut items: Vec<InlineItem> = Vec::new();
        let mut buf = String::new();
        let mut prev_ws = true;
        if let Some(mw) = marker_width {
            let buf_start = buf.len();
            buf.push('\u{FFFC}');
            items.push(InlineItem {
                edges: Vec::new(),
                owner_elem: container_id,
                shaped_text: "\u{FFFC}".to_owned(),
                buf_start,
                buf_end: buf.len(),
                payload: InlinePayload::ListMarker { width: mw },
            });
        }
        self.collect_inline_children(
            container_id,
            children,
            false,
            &mut items,
            &mut buf,
            &mut prev_ws,
        );
        while items.last().is_some_and(InlineItem::is_space) {
            if let Some(popped) = items.pop() {
                buf.truncate(popped.buf_start);
            }
        }
        if items.is_empty() {
            return (0.0, 0.0);
        }
        let atomics: Vec<NodeId> = items
            .iter()
            .filter_map(|it| match it.payload {
                InlinePayload::Atomic { elem_id } => Some(elem_id),
                _ => None,
            })
            .collect();
        let contributions: Vec<(NodeId, (f64, f64))> = atomics
            .iter()
            .map(|&a| (a, self.outer_intrinsic_contribution(a)))
            .collect();

        let widest = |ctx: &mut Self, use_min: bool| -> f64 {
            for &(a, (mn, mx)) in &contributions {
                ctx.atomic_boxes.insert(
                    a,
                    AtomicBox {
                        margin_width: if use_min { mn } else { mx },
                        margin_height: 0.0,
                        baseline: 0.0,
                    },
                );
            }
            let limit = if use_min { 0.0 } else { f64::INFINITY };
            let lines = ctx.compute_line_breaks(
                container_id,
                &items,
                &buf,
                &container_style,
                limit,
                false,
                use_min,
            );
            let mut w: f64 = 0.0;
            for line in &lines {
                let end = trim_trailing_spaces(&items, line.range.start, line.range.end);
                let indent = line_indent(&container_style, limit, line.range.start == 0);
                let mut lw = ctx.measure_line_inline_size_at(
                    &items[line.range.start..end],
                    false,
                    ParagraphContext::around(&items, line.range.start, end).with_tab_origin(indent),
                    line.trim_start,
                );
                lw += indent;
                if let Some(o) = line.hyphen_owner {
                    lw += ctx.hyphen_advance(o);
                }
                // 与行内定位采用同一 LayoutUnit 精度。若按最近值取整，收缩包裹的盒子
                // 会比实际行宽窄一个单位，居中起点发生负偏移并传给后续 flex 项。
                w = w.max(ceil_layout_unit(lw));
            }
            w
        };
        let min_c = widest(self, true);
        let max_c = widest(self, false);
        (min_c, max_c.max(min_c))
    }
}
