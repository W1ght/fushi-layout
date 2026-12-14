//! `-webkit-text-stroke`：给字形 run 补登记描边。描边属于文字绘制样式，
//! 不改变排版，也不作用于装饰线（Blink `TextPaintStyle::stroke_width`）。
//! 着重号与正文同属一个文本片段，一并描边（Blink `DrawEmphasisMarks` 走同一套绘制模式）。
use super::LayoutContext;
use crate::frame::PaintRuns;

impl LayoutContext<'_> {
    pub(super) fn register_text_strokes(&self, runs: &mut PaintRuns) {
        for (index, owner) in runs.glyph_runs() {
            // 绘制项可能挂在文本节点上；样式属于其父元素。
            let element = if self.dom.tag_name(owner).is_some() {
                owner
            } else {
                match self.dom.node(owner).parent {
                    Some(parent) => parent,
                    None => continue,
                }
            };
            let Some(style) = self.styles.get(&element) else {
                continue;
            };
            if let Some((width, color)) = style.decoration.stroke.resolve(style.color) {
                runs.record_glyph_stroke(index, width, color);
            }
        }
    }
}
