//! 表格单元格宽度计算 quirk（Quirks Mode Standard §3.10 “The table cell width calculation quirk”，
//! 俗称 sticky images）。
//!
//! Blink 对照：`InlineNode::IsStickyImagesQuirkForContentSize`、
//! `InlineNode::TextContentForStickyImagesQuirk` 与 line_breaker.cc 的 `sticky_images_quirk_`。
//! 只在完整 quirks（`InQuirksMode()`）下、`display: table-cell` 且行内尺寸为 `auto` 的单元格
//! 自己的行内格式化上下文里，求内容尺寸（`LineBreakerMode != kContent`）时生效：
//!
//! - 断行文本里图片的 U+FFFC 换成 U+00A0（GL 类），交给 UAX #14 判定图片与相邻文字之间
//!   能否断行：`"One " <img>` 可在空格后断，`"One"<img>` 与 `<img>"two"` 不可断；
//! - 图片之后不断行（`CanBreakAfterAtomicInline` 对图片返回 false，段尾除外）；
//! - 非图片的原子盒之后照常可断（即使后面紧跟图片）。
//!
//! 真正排版断行（`kContent`）不受影响。引擎里求内容尺寸只有 min-content 需要断行
//! （max-content 只按强制断行分行），所以挂在 `for_min_content` 上。

use super::{InlineItem, InlinePayload, LayoutContext};
use crate::dom::NodeId;
use crate::style::{LengthOrAuto, TableRole};

/// 替代图片 U+FFFC 的断行字符。Blink 用 U+00A0；这里取同属 UAX #14 GL 类、且与 U+FFFC
/// 同为 3 字节 UTF-8 的 U+202F，使行内项的字节偏移保持不变，断行规则完全一致。
const STICKY_IMAGE_GLUE: &str = "\u{202F}";

impl LayoutContext<'_> {
    /// Blink `InlineNode::IsStickyImagesQuirkForContentSize`。
    ///
    /// 引擎的单元格行内内容不另设匿名块节点；Blink 在单元格同时含块级子盒时把行内内容包进
    /// 匿名块（其 display 不是 table-cell），quirk 随之不生效，这里同样排除。
    pub(super) fn is_sticky_images_quirk_for_content_size(&self, container_id: NodeId) -> bool {
        if !self.mode.in_quirks() {
            return false;
        }
        let style = self.style(container_id);
        if style.table.role != TableRole::Cell {
            return false;
        }
        let logical_width = if style.writing_mode.is_vertical() {
            style.height
        } else {
            style.width
        };
        if logical_width != LengthOrAuto::Auto {
            return false;
        }
        // 浮动与绝对定位子盒不引起匿名块包裹（引擎的 `is_block_level` 把浮动也算作块级）。
        let children = self.dom.node(container_id).children.clone();
        let flat = self.flatten_display_contents_readonly(&children);
        !flat.iter().any(|&c| {
            self.is_block_level(c)
                && self.participates_in_flow(c)
                && self.style(c).float == crate::style::FloatSide::None
        })
    }

    /// Blink `InlineItem::IsImage`（`LayoutImage` 及其子类 `LayoutMedia`）。
    pub(super) fn is_sticky_image_item(&self, item: &InlineItem) -> bool {
        match item.payload {
            InlinePayload::Atomic { elem_id } => {
                item.shaped_text == "\u{FFFC}"
                    && matches!(self.dom.tag_name(elem_id), Some("img" | "video" | "audio"))
            }
            _ => false,
        }
    }

    /// Blink `TextContentForStickyImagesQuirk`：把图片的对象替换符换成不断行空格类字符。
    pub(super) fn text_content_for_sticky_images(
        &self,
        items: &[InlineItem],
        logical_buf: &str,
    ) -> String {
        let mut text = logical_buf.to_owned();
        for item in items {
            if self.is_sticky_image_item(item)
                && text.get(item.buf_start..item.buf_end) == Some("\u{FFFC}")
            {
                text.replace_range(item.buf_start..item.buf_end, STICKY_IMAGE_GLUE);
            }
        }
        text
    }

    /// sticky images 下原子盒边界的断行机会（替代默认的「原子盒两侧可断」）。
    /// 返回 `None` 时沿用默认规则。
    pub(super) fn sticky_atomic_break(
        &self,
        left: &InlineItem,
        right: &InlineItem,
        is_atomic: impl Fn(&InlineItem) -> bool,
    ) -> Option<bool> {
        if self.is_sticky_image_item(left) {
            // `CanBreakAfterAtomicInline`：图片之后不可断。
            return Some(false);
        }
        if self.is_sticky_image_item(right) {
            // 非图片原子盒之后照常可断；文字之后由 GL 类字符按 UAX #14 判定。
            return Some(is_atomic(left));
        }
        None
    }
}
