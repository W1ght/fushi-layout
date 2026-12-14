//! CSS Sizing 4 §5 `aspect-ratio` 的非替换盒尺寸机制（横排）。
//!
//! 对照 Chromium 158（Blink 分支 refs/branch-heads/8127）：
//! - `length_utils.cc`：`InlineSizeFromAspectRatio` / `BlockSizeFromAspectRatio`（LayoutUnit `MulDiv`
//!   截断）、`ComputeInlineSizeForFragmentInternal`（何时由块尺寸反推行内尺寸、自动最小尺寸）、
//!   `ComputeBlockSizeForFragmentInternal`（由行内尺寸换算块尺寸、内容撑高）、
//!   `ComputeMinMaxInlineSizes` 与 `ComputeTransferredMinMaxInlineSizes`（另一轴 min/max 经比例转移，
//!   先被本轴 max 夹住）、`ComputeMinAndMaxContentContributionInternal`（内在贡献）；
//! - `block_node.cc` `BlockNode::ComputeMinMaxSizes`：块尺寸确定时 min/max-content 都取比例换算值，
//!   否则内容尺寸被转移的 min/max 约束；
//! - `flex/flex_layout_algorithm.cc`：弹性基准尺寸与自动最小尺寸（内容尺寸建议取比例换算值与
//!   min-intrinsic 的较大者），单行、交叉尺寸确定且 `stretch` 时以拉伸后的块尺寸换算；
//! - `absolute_utils.cc` `ComputeOofInlineDimensions`：绝对定位的 fit-content 与自动最小尺寸；
//! - `physical_size.cc` `LayoutRatioFromSizeF`：比例的定点表示（连分数逼近）。
//!
//! 尺寸约定：模块内部按 Blink 用边框盒尺寸计算，对外接口返回引擎通用的内容区尺寸。
//! 竖排、替换元素（见 `images::Intrinsic::with_aspect_ratio`）与表格部件不经此模块。

use super::{LayoutContext, NodeId};
use crate::style::{
    AlignItems, BoxSizing, ComputedStyle, Display, FlexDirection, LengthOrAuto, MaxSize, MinSize,
    Overflow, TableRole, WritingMode,
};

/// LayoutUnit 原始值上下界（`int32_t`，`FromRawValueWithClamp` 饱和）。
const RAW_MAX: i64 = i32::MAX as i64;
const RAW_MIN: i64 = i32::MIN as i64;

fn clamp_raw(raw: i64) -> i64 {
    raw.clamp(RAW_MIN, RAW_MAX)
}

/// CSS px 转 LayoutUnit 原始值（1/64 px）。引擎的布局尺寸本就落在 1/64 网格上，取最近值。
fn to_raw(px: f64) -> i64 {
    if px.is_nan() {
        return 0;
    }
    clamp_raw((px * 64.).round() as i64)
}

fn from_raw(raw: i64) -> f64 {
    raw as f64 / 64.
}

/// `FixedPoint::MulDiv`：`int64` 乘后整除（向零截断），再饱和回 `int32`。
fn mul_div(value: i64, m: i64, d: i64) -> i64 {
    if d == 0 {
        return clamp_raw(value);
    }
    clamp_raw(value * m / d)
}

/// `aspect-ratio` 的布局表示：`PhysicalSize(width, height)`，两分量都是 LayoutUnit 原始值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Ratio {
    width: i64,
    height: i64,
}

/// Blink `LayoutRatioFromSizeF`。计算值只保留 `宽 / 高` 的比值，按 `SizeF(ratio, 1)` 进入：
/// 能无损转成 LayoutUnit 时直接用，否则对 float 比值做至多 16 步连分数逼近（误差 < 1e-6）。
/// 同一有理数的不同表示在 `MulDiv` 下结果相同，因此 `16 / 9` 等写法与 Blink 的
/// `{16, 9}` 精确表示等价。
pub(super) fn layout_ratio(ratio: f64) -> Option<Ratio> {
    if !(ratio.is_finite() && ratio > 0.) {
        return None;
    }
    let width = ratio as f32;
    // `LayoutUnit(float)`：乘 64 后截断。
    let raw_width = clamp_raw((width * 64.) as i64);
    if raw_width as f32 / 64. == width {
        return (raw_width > 0).then_some(Ratio {
            width: raw_width,
            height: 64,
        });
    }
    let initial = width;
    let mut x = initial;
    let saturate = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
    let (mut h0, mut h1, mut k0, mut k1): (i64, i64, i64, i64) = (0, 1, 1, 0);
    for _ in 0..16 {
        if !x.is_finite() {
            break;
        }
        let estimate = h1 as f32 / k1 as f32;
        if (initial - estimate).abs() < 0.000_001 {
            break;
        }
        // `base::ClampFloor<int>`。
        let a = saturate(x.floor() as i64);
        let h2 = saturate(h1 * a + h0);
        let k2 = saturate(k1 * a + k0);
        if h2 == RAW_MAX || k2 == RAW_MAX {
            break;
        }
        h0 = h1;
        k0 = k1;
        h1 = h2;
        k1 = k2;
        x = 1. / (x - a as f32);
    }
    if h1 == 0 || k1 == 0 {
        // 逼近失败时退回截断后的比例；宽为 0 时比例为空，等同 `auto`。
        return (raw_width > 0).then_some(Ratio {
            width: raw_width,
            height: 64,
        });
    }
    Some(Ratio {
        width: h1,
        height: k1,
    })
}

/// 一组 min / max（边框盒，px）；`max` 为 `INFINITY` 表示 `LayoutUnit::Max()`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MinMax {
    min: f64,
    max: f64,
}

impl MinMax {
    /// `MinMaxSizes::ClampSizeToMinAndMax`：min 优先于 max。
    fn clamp(self, value: f64) -> f64 {
        self.min.max(value.min(self.max))
    }
}

/// 横排非替换盒的比例参数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Aspect {
    ratio: Ratio,
    /// `ComputedStyle::BoxSizingForAspectRatio`：只写 `<ratio>` 时随 `box-sizing`，
    /// `auto && <ratio>` 对非替换元素按 content-box。
    border_box: bool,
    /// 水平 / 垂直方向边框 + 内边距之和。
    hp: f64,
    vp: f64,
}

impl Aspect {
    fn new(ratio: Ratio, border_box: bool, hp: f64, vp: f64) -> Self {
        Self {
            ratio,
            border_box,
            hp,
            vp,
        }
    }

    fn of(style: &ComputedStyle) -> Option<Self> {
        let ratio = layout_ratio(style.image.aspect.ratio?)?;
        let border_box = !style.image.aspect.auto && style.box_sizing == BoxSizing::BorderBox;
        let hp =
            style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
        let vp =
            style.padding[0] + style.padding[2] + style.border_width[0] + style.border_width[2];
        Some(Self::new(ratio, border_box, hp, vp))
    }

    /// Blink `InlineSizeFromAspectRatio`：由边框盒块尺寸求边框盒行内尺寸。
    fn inline_from_block(&self, block: f64) -> f64 {
        let (bp_inline, bp_block) = (to_raw(self.hp), to_raw(self.vp));
        let block = to_raw(block);
        let raw = if self.border_box {
            bp_inline.max(mul_div(block, self.ratio.width, self.ratio.height))
        } else {
            clamp_raw(mul_div(block - bp_block, self.ratio.width, self.ratio.height) + bp_inline)
        };
        from_raw(raw)
    }

    /// Blink `BlockSizeFromAspectRatio`：由边框盒行内尺寸求边框盒块尺寸。
    fn block_from_inline(&self, inline: f64) -> f64 {
        let (bp_inline, bp_block) = (to_raw(self.hp), to_raw(self.vp));
        let inline = to_raw(inline);
        let raw = if self.border_box {
            bp_block.max(mul_div(inline, self.ratio.height, self.ratio.width))
        } else {
            clamp_raw(mul_div(inline - bp_inline, self.ratio.height, self.ratio.width) + bp_block)
        };
        from_raw(raw)
    }

    /// Blink `ComputeTransferredMinMaxInlineSizes`：块轴 min/max 经比例转为行内轴 min/max，
    /// 块轴 min 为 0 时不转移，max 为无穷时不转移；转移后 min 优先。
    fn transferred_inline(&self, block: MinMax) -> MinMax {
        let mut out = MinMax {
            min: 0.,
            max: f64::INFINITY,
        };
        if block.min > 0. {
            out.min = self.inline_from_block(block.min);
        }
        if block.max.is_finite() {
            out.max = self.inline_from_block(block.max);
        }
        out.max = out.max.max(out.min);
        out
    }
}

/// `MinMaxSizes::ShrinkToFit`：`max(min-content, min(max-content, 可用空间))`。
fn shrink_to_fit(min: f64, max: f64, available: f64) -> f64 {
    min.max(max.min(available))
}

/// `ComputedStyle::IsOverflowValueScrollableInline / Block`（横排）：hidden / scroll / auto。
fn scrollable(overflow: Overflow) -> bool {
    matches!(
        overflow,
        Overflow::Hidden | Overflow::Scroll | Overflow::Auto
    )
}

/// 元素 `BlockNode::ComputeMinMaxSizes(kContent)` 的结果（边框盒）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct ContentSizes {
    min: f64,
    max: f64,
    /// 块尺寸确定、min/max-content 直接取自比例（Blink `applied_aspect_ratio`）。
    applied: bool,
}

fn has_inline_keyword(style: &ComputedStyle) -> bool {
    matches!(style.min_width, MinSize::MinContent | MinSize::MaxContent)
        || matches!(
            style.max_width,
            MaxSize::MinContent | MaxSize::MaxContent | MaxSize::FitContent
        )
}

impl LayoutContext<'_> {
    /// 本盒适用的比例参数：横排、非替换、非表格部件、非行内盒且 `aspect-ratio` 非 auto。
    fn aspect_for(&self, id: NodeId, style: &ComputedStyle) -> Option<Aspect> {
        if style.writing_mode != WritingMode::HorizontalTb
            || style.table.role != TableRole::Other
            || matches!(
                style.display,
                Display::Inline | Display::None | Display::Contents
            )
            || crate::images::is_replaced(self.dom.tag_name(id))
        {
            return None;
        }
        Aspect::of(style)
    }

    /// 本盒的尺寸是否受 `aspect-ratio` 约束（横排非替换盒）。
    pub(super) fn aspect_applies(&self, id: NodeId, style: &ComputedStyle) -> bool {
        self.aspect_for(id, style).is_some()
    }

    /// 初始几何的确定块尺寸（边框盒）：父级指定的高度，或可解析的 `height`，再经 min/max-height。
    /// 对应 Blink `CalculateInitialFragmentGeometry` 里不依赖内容的 `ComputeBlockSizeForFragment`。
    fn aspect_definite_height(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        asp: &Aspect,
    ) -> Option<f64> {
        let cb_h = self.containing_block_definite_height(id);
        let content = match self.height_override.get(&id) {
            Some(&h) => h,
            None => {
                let raw = self.resolve_length_raw(style.height, cb_h)?;
                Self::to_content_size(raw, asp.vp, style.box_sizing)
            }
        };
        Some(self.clamp_content_height(content, style, cb_h, asp.vp) + asp.vp)
    }

    /// Blink `ComputeInitialMinMaxBlockSizes`（边框盒）：不可解析的 min 取边框 + 内边距，max 取无穷。
    fn aspect_initial_block_min_max(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        asp: &Aspect,
    ) -> MinMax {
        let cb_h = self.containing_block_definite_height(id);
        let min = self
            .resolve_min_size_content(style.min_height, cb_h, asp.vp, style.box_sizing, None)
            .map_or(asp.vp, |v| v + asp.vp);
        let max = self
            .resolve_max_size_content(style.max_height, cb_h, asp.vp, style.box_sizing, None)
            .map_or(f64::INFINITY, |v| v + asp.vp);
        MinMax {
            min,
            max: max.max(min),
        }
    }

    /// Blink `BlockNode::ComputeMinMaxSizes(kContent)`：块尺寸确定时 min/max-content 都是比例换算值；
    /// 否则取内容的 min/max-content，再被块轴 min/max 转移来的范围约束。
    fn aspect_content_sizes(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        asp: &Aspect,
        block: Option<f64>,
    ) -> ContentSizes {
        if let Some(b) = block {
            let w = asp.inline_from_block(b);
            return ContentSizes {
                min: w,
                max: w,
                applied: true,
            };
        }
        let (mn, mx) = self.intrinsic_widths(id);
        let t = asp.transferred_inline(self.aspect_initial_block_min_max(id, style, asp));
        ContentSizes {
            min: t.clamp(mn + asp.hp),
            max: t.clamp(mx + asp.hp),
            applied: false,
        }
    }

    /// 自动最小尺寸 `min-intrinsic`（Blink `SizeType::kIntrinsic`）：不经比例的内容 min-content（边框盒）。
    fn aspect_min_intrinsic(&mut self, id: NodeId, asp: &Aspect) -> f64 {
        self.intrinsic_widths(id).0 + asp.hp
    }

    /// Blink `ComputeMinMaxInlineSizes`（`TransferredSizesMode::kNormal`，`width: auto`）：
    /// `min-width`（auto 时取自动最小尺寸，并被 max 夹住）、`max-width`，再并入块轴转移来的范围：
    /// 转移的 min 先被本轴 max 夹住，转移的 max 只能收紧。
    #[allow(clippy::too_many_arguments)]
    fn aspect_inline_min_max(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        asp: &Aspect,
        containing: Option<f64>,
        auto_min: Option<f64>,
        keyword_sizes: (f64, f64),
    ) -> MinMax {
        let hp = asp.hp;
        let keywords = Some((
            (keyword_sizes.0 - hp).max(0.),
            (keyword_sizes.1 - hp).max(0.),
        ));
        let mut min = match (style.min_width, auto_min) {
            (MinSize::Auto, Some(a)) => a,
            (other, _) => self
                .resolve_min_size_content(other, containing, hp, style.box_sizing, keywords)
                .map_or(hp, |v| v + hp),
        };
        let mut max = self
            .resolve_max_size_content(style.max_width, containing, hp, style.box_sizing, keywords)
            .map_or(f64::INFINITY, |v| v + hp);
        if auto_min.is_some() && style.min_width == MinSize::Auto {
            min = min.min(max);
        }
        let t = asp.transferred_inline(self.aspect_initial_block_min_max(id, style, asp));
        min = min.max(t.min.min(max));
        max = max.min(t.max);
        MinMax {
            min,
            max: max.max(min),
        }
    }

    /// `width: auto` 的非替换盒按比例求内容区宽度（Blink `ComputeInlineSizeForFragmentInternal`，
    /// 绝对定位对应 `ComputeOofInlineDimensions`）。
    ///
    /// - `stretch`：auto 按 stretch（正常流块级盒、网格项目的 `normal`、双侧偏移的绝对定位，
    ///   即 `kStretchImplicit`）；否则按 fit-content（行内块、浮动、单侧偏移的绝对定位）。
    /// - `inline_available`：扣除外边距前的可用行内空间；`containing` 用于百分比 min/max-width。
    /// - `implicit_block`：fit-content 时块轴按隐式拉伸得到的确定尺寸（边框盒），
    ///   例如上下偏移都给定的绝对定位盒。
    ///
    /// 块尺寸确定时（`height` 可解析，或 fit-content 下的隐式拉伸块尺寸），auto 按 fit-content
    /// 解析为比例换算值，并施加自动最小尺寸（内容 min-content，滚动容器除外）；否则 stretch 或
    /// 收缩适应内容。两种情况都并入块轴 min/max 经比例转移的范围。
    /// 不适用（无比例、竖排、替换元素、`width` 非 auto）时返回 `None`。
    pub(super) fn aspect_auto_width(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        containing: f64,
        inline_available: f64,
        stretch: bool,
        implicit_block: Option<f64>,
    ) -> Option<f64> {
        if !matches!(style.width, LengthOrAuto::Auto) || style.width_max_content {
            return None;
        }
        let asp = self.aspect_for(id, style)?;
        let hp = asp.hp;
        let block = self.aspect_definite_height(id, style, &asp).or(if stretch {
            None
        } else {
            implicit_block
        });
        let may_apply = block.is_some();
        let margins = [3, 1]
            .iter()
            .map(|&i| {
                if style.margin_auto[i] {
                    0.
                } else {
                    style.margin[i]
                }
            })
            .sum::<f64>();
        let available = (inline_available - margins).max(0.);
        let needs_content = !stretch || may_apply || has_inline_keyword(style);
        let sizes = if needs_content {
            Some(self.aspect_content_sizes(id, style, &asp, block))
        } else {
            None
        };
        let extent = match sizes {
            Some(s) if !stretch || may_apply => shrink_to_fit(s.min, s.max, available),
            _ => available.max(hp),
        };
        let auto_min = if may_apply && !scrollable(style.overflow_x) {
            Some(self.aspect_min_intrinsic(id, &asp))
        } else {
            None
        };
        let keyword_sizes = sizes.map_or((hp, hp), |s| (s.min, s.max));
        let range =
            self.aspect_inline_min_max(id, style, &asp, Some(containing), auto_min, keyword_sizes);
        Some((range.clamp(extent) - hp).max(0.))
    }

    /// 正常流块级盒（含弹性 / 网格容器自身）的 `width: auto` 按比例解析后写回本地样式副本，
    /// 后续的外边距、`margin: auto` 与 RTL 对齐照常按确定宽度处理。父级已指定宽度时不处理。
    pub(super) fn aspect_resolve_block_width(
        &mut self,
        id: NodeId,
        style: &mut ComputedStyle,
        containing: f64,
    ) {
        if self.width_override.contains_key(&id) {
            return;
        }
        if let Some(w) = self.aspect_auto_width(id, style, containing, containing, true, None) {
            let hp =
                style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3];
            let specified = if style.box_sizing == BoxSizing::BorderBox {
                w + hp
            } else {
                w
            };
            style.width = LengthOrAuto::Px(specified);
        }
    }

    /// `height: auto` 时由边框盒宽度换算的内容区高度（Blink `ComputeBlockSizeForFragmentInternal`）：
    /// auto 按 fit-content 取比例换算值；`min-height: auto` 且块轴不可滚动时，自动最小尺寸为内容
    /// 高度（`content_height`），内容溢出时盒子随之撑高。`max-height` 由调用方随后统一夹住
    /// （与 Blink「自动最小尺寸先被 max 夹住」等价）。不适用时返回 `None`。
    pub(super) fn aspect_auto_block_size(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        border_width: f64,
        content_height: f64,
    ) -> Option<f64> {
        let asp = self.aspect_for(id, style)?;
        let ratio_h = (asp.block_from_inline(border_width) - asp.vp).max(0.);
        let auto_min = style.min_height == MinSize::Auto && !scrollable(style.overflow_y);
        Some(if auto_min {
            ratio_h.max(content_height)
        } else {
            ratio_h
        })
    }

    /// 由确定的内容区宽度换算的内容区高度（不含内容撑高），供列方向弹性项目的弹性基准尺寸
    /// （Blink flex 的 `BlockSizeFunc(kContent)`）。
    pub(super) fn aspect_height_from_width(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        content_width: f64,
    ) -> Option<f64> {
        let asp = self.aspect_for(id, style)?;
        Some((asp.block_from_inline(content_width + asp.hp) - asp.vp).max(0.))
    }

    /// 子盒对父盒内在宽度的贡献（内容区，`width: auto`），Blink
    /// `ComputeMinAndMaxContentContributionInternal`：取 `kContent` 尺寸，块尺寸确定（比例生效）时
    /// 施加自动最小尺寸，再经 min/max-width 与转移范围约束。无比例时就是 `intrinsic_widths`。
    pub(super) fn aspect_contribution_widths(&mut self, id: NodeId) -> (f64, f64) {
        let style = self.style(id).clone();
        let Some(asp) = self.aspect_for(id, &style) else {
            return self.intrinsic_widths(id);
        };
        let block = self.aspect_definite_height(id, &style, &asp);
        let s = self.aspect_content_sizes(id, &style, &asp, block);
        let auto_min = if s.applied && !scrollable(style.overflow_x) {
            Some(self.aspect_min_intrinsic(id, &asp))
        } else {
            None
        };
        let range = self.aspect_inline_min_max(id, &style, &asp, None, auto_min, (s.min, s.max));
        // `sizes.Constrain(max)` 后 `sizes.Encompass(min)`。
        let min = s.min.min(range.max).max(range.min);
        let max = s.max.min(range.max).max(range.min);
        ((min - asp.hp).max(0.), (max - asp.hp).max(0.))
    }

    /// 行方向、单行、交叉尺寸确定且 `stretch` 的弹性项目（`height: auto`）在测量时的块尺寸
    /// （边框盒）：Blink `BuildSpaceForLayout` 给它 `kStretchExplicit`，初始几何即拉伸后的高度。
    fn flex_stretched_block(
        &self,
        container: NodeId,
        style: &ComputedStyle,
        asp: &Aspect,
    ) -> Option<f64> {
        let cs = self.style(container);
        if cs.grid.active
            || cs.flex_wrap
            || !matches!(
                cs.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
            || !matches!(style.height, LengthOrAuto::Auto)
        {
            return None;
        }
        let align = match style.align_self {
            AlignItems::Auto => cs.align_items,
            a => a,
        };
        if align != AlignItems::Stretch {
            return None;
        }
        let cvp = cs.padding[0] + cs.padding[2] + cs.border_width[0] + cs.border_width[2];
        let container_h = match self.height_override.get(&container) {
            Some(&h) => h,
            None => {
                let raw = self.resolve_length_raw(cs.height, None)?;
                Self::to_content_size(raw, cvp, cs.box_sizing)
            }
        };
        let container_h = self.clamp_content_height(container_h, cs, None, cvp);
        let border = (container_h - style.margin[0] - style.margin[2]).max(asp.vp);
        Some(self.clamp_content_height(border - asp.vp, style, Some(container_h), asp.vp) + asp.vp)
    }

    /// 行方向弹性项目的 `(自动最小尺寸的内容尺寸建议, max-content)`（内容区），Blink
    /// `FlexLayoutAlgorithm::ConstructAndAppendFlexItems`：`MinMaxSizesFunc(kContent)` 在块尺寸
    /// （显式高度或单行拉伸）确定时就是比例换算值；非替换的比例盒的内容尺寸建议还要不小于
    /// `kIntrinsic` 的 min-content。弹性基准尺寸（`flex-basis: auto` 且 `width: auto`）取 max-content。
    pub(super) fn aspect_flex_item_intrinsic(
        &mut self,
        container: NodeId,
        id: NodeId,
    ) -> Option<(f64, f64)> {
        let style = self.style(id).clone();
        let asp = self.aspect_for(id, &style)?;
        let block = self
            .aspect_definite_height(id, &style, &asp)
            .or_else(|| self.flex_stretched_block(container, &style, &asp));
        let s = self.aspect_content_sizes(id, &style, &asp, block);
        let suggestion = s.min.max(self.aspect_min_intrinsic(id, &asp));
        Some(((suggestion - asp.hp).max(0.), (s.max - asp.hp).max(0.)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aspect(ratio: f64, border_box: bool, hp: f64, vp: f64) -> Aspect {
        Aspect::new(layout_ratio(ratio).unwrap(), border_box, hp, vp)
    }

    #[test]
    fn layout_ratio_matches_blink_representation() {
        // 能无损表示：SizeF(2, 1) -> {128, 64}。
        assert_eq!(
            layout_ratio(2.).unwrap(),
            Ratio {
                width: 128,
                height: 64
            }
        );
        assert_eq!(
            layout_ratio(1.5).unwrap(),
            Ratio {
                width: 96,
                height: 64
            }
        );
        // 16 / 9 不能无损表示，连分数逼近到 16:9。
        assert_eq!(
            layout_ratio(16. / 9.).unwrap(),
            Ratio {
                width: 16,
                height: 9
            }
        );
        assert_eq!(
            layout_ratio(1. / 3.).unwrap(),
            Ratio {
                width: 1,
                height: 3
            }
        );
        assert!(layout_ratio(0.).is_none());
        assert!(layout_ratio(f64::INFINITY).is_none());
        // 小于 1/64 的比例无法直接表示，连分数逼近到 1:1000。
        assert_eq!(
            layout_ratio(0.001).unwrap(),
            Ratio {
                width: 1,
                height: 1000
            }
        );
    }

    #[test]
    fn mul_div_truncates_toward_zero() {
        // 10px 宽、ratio 3：640 * 64 / 192 = 213.33 -> 213 -> 3.328125px。
        let a = aspect(3., false, 0., 0.);
        assert_eq!(a.block_from_inline(10.), 3.328125);
        // 16:9：50px -> 3200 * 9 / 16 = 1800 -> 28.125px。
        let a = aspect(16. / 9., false, 0., 0.);
        assert_eq!(a.block_from_inline(50.), 28.125);
        // 反推：30px 高 -> 1920 * 16 / 9 = 3413.33 -> 3413 -> 53.328125px。
        assert_eq!(a.inline_from_block(30.), 53.328125);
    }

    #[test]
    fn box_sizing_selects_the_sized_box() {
        // content-box：边框 + 内边距在比例之外（水平 10、垂直 6）。
        let a = aspect(2., false, 10., 6.);
        // 边框盒宽 50 -> 内容 40 -> 内容高 20 -> 边框盒高 26。
        assert_eq!(a.block_from_inline(50.), 26.);
        // 边框盒高 26 -> 内容 20 -> 内容宽 40 -> 边框盒宽 50。
        assert_eq!(a.inline_from_block(26.), 50.);
        // border-box：比例作用于边框盒，且不小于边框 + 内边距。
        let b = aspect(2., true, 10., 6.);
        assert_eq!(b.block_from_inline(50.), 25.);
        assert_eq!(b.block_from_inline(10.), 6.);
        assert_eq!(b.inline_from_block(4.), 10.);
    }

    #[test]
    fn transferred_min_max_follow_blink() {
        let a = aspect(2., false, 0., 0.);
        // min-height 20、max-height 30 -> min-width 40、max-width 60。
        let t = a.transferred_inline(MinMax { min: 20., max: 30. });
        assert_eq!(t, MinMax { min: 40., max: 60. });
        // 块轴 min 为 0、max 无穷时不转移。
        let t = a.transferred_inline(MinMax {
            min: 0.,
            max: f64::INFINITY,
        });
        assert_eq!(
            t,
            MinMax {
                min: 0.,
                max: f64::INFINITY
            }
        );
        // border-box 下块轴最小值即边框 + 内边距（8）时，转移的 min 为 max(hp, 8 * 2) = 16。
        let b = aspect(2., true, 4., 8.);
        let t = b.transferred_inline(MinMax {
            min: 8.,
            max: f64::INFINITY,
        });
        assert_eq!(t.min, 16.);
        // 转移后 min 优先于 max。
        let t = a.transferred_inline(MinMax { min: 30., max: 20. });
        assert_eq!(t, MinMax { min: 60., max: 60. });
    }

    #[test]
    fn clamp_and_shrink_to_fit() {
        let range = MinMax { min: 40., max: 30. };
        // min 优先。
        assert_eq!(range.clamp(10.), 40.);
        let range = MinMax { min: 10., max: 30. };
        assert_eq!(range.clamp(50.), 30.);
        assert_eq!(range.clamp(20.), 20.);
        // 比例生效时 min-content = max-content = 比例值，fit-content 即比例值（可超出可用空间）。
        assert_eq!(shrink_to_fit(120., 120., 80.), 120.);
        assert_eq!(shrink_to_fit(20., 100., 80.), 80.);
        assert_eq!(shrink_to_fit(20., 60., 80.), 60.);
    }

    #[test]
    fn inline_size_from_height_with_transferred_limits() {
        // height 30、ratio 2、max-height 无、max-width 50：fit-content 得 60，再被 max-width 夹到 50。
        let a = aspect(2., false, 0., 0.);
        let w = a.inline_from_block(30.);
        assert_eq!(w, 60.);
        let range = MinMax { min: 0., max: 50. };
        assert_eq!(range.clamp(shrink_to_fit(w, w, 300.)), 50.);
        // 自动最小尺寸：内容 min-content 70 > 比例值 60 时取 70（被 max 夹住前）。
        let range = MinMax {
            min: 70.,
            max: f64::INFINITY,
        };
        assert_eq!(range.clamp(w), 70.);
    }
}
