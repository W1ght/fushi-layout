//! 表单控件接入排版：默认内容尺寸与基线。具体规则见 `style/forms.rs`，这里只提供字体度量与行高换算。
use super::{LayoutContext, NodeId, Rect};
use crate::style::{forms, ComputedStyle, LineHeight};

impl LayoutContext<'_> {
    /// 控件内容区的默认行向尺寸；不是控件或没有默认值时为 `None`。
    pub(super) fn control_inline_size(&self, id: NodeId) -> Option<f64> {
        let style = self.styles.get(&id)?;
        style.control?;
        forms::intrinsic_inline(self.dom, id, style, self.fonts)
    }

    /// 控件 `height: auto` 时的内容高度。
    pub(super) fn control_block_size(&self, id: NodeId, style: &ComputedStyle) -> Option<f64> {
        style.control?;
        let metrics = self.resolve_font_metrics(style);
        forms::intrinsic_block(self.dom, id, style, metrics, |lh| {
            self.line_height_px(style, lh)
        })
    }

    /// 控件作为原子行内盒时的基线（到外边距盒顶的距离）。
    pub(super) fn control_baseline(
        &self,
        style: &ComputedStyle,
        border_box: Rect,
        margin_top: f64,
        flow_baseline: Option<f64>,
    ) -> Option<f64> {
        style.control?;
        let metrics = self.resolve_font_metrics(style);
        forms::baseline(style, border_box, margin_top, flow_baseline, metrics, |lh| {
            self.line_height_px(style, lh)
        })
    }

    /// 以 `style` 的字体把行高取值换算为像素，规则与行盒相同。
    fn line_height_px(&self, style: &ComputedStyle, line_height: LineHeight) -> f64 {
        if line_height == style.line_height {
            return self.resolve_line_height(style);
        }
        let mut probe = style.clone();
        probe.line_height = line_height;
        self.resolve_line_height(&probe)
    }
}
