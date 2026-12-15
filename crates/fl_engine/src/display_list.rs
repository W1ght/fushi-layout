//! 平台无关显示列表（供 Fushi Flutter / Impeller 侧绘制）。
//!
//! 引擎不依赖任何 GPU 或窗口系统；布局结束后产出粗粒度显示列表，跨 FFI 一次交付给绘制层。
//!
//! 几何类型用引擎自己的 [`crate::fragments::Rect`]，不再借用对照格式 `fl_tree::Rect`（Issue #58）：
//! 两者 JSON 字段相同（`x` / `y` / `width` / `height`），旧版 `--display-list-out` 输出逐字节不变。

use crate::fragments::Rect;
use serde::{Deserialize, Serialize};

/// 单个整形后的字形定位（相对 run 原点或视口坐标，单位 CSS px）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionedGlyph {
    pub glyph_id: u16,
    pub x: f64,
    pub y: f64,
    pub x_advance: f64,
    pub y_advance: f64,
}

/// 渲染命令。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DisplayItem {
    /// 填充矩形（背景等）。
    FillRect { rect: Rect, color: [u8; 4] },
    /// 边框矩形。
    BorderRect {
        rect: Rect,
        widths: [f64; 4],
        color: [u8; 4],
    },
    /// 一段同字体、同字号、同颜色的字形 run。
    GlyphRun {
        font_family: String,
        font_size: f64,
        font_weight: u16,
        color: [u8; 4],
        baseline_y: f64,
        glyphs: Vec<PositionedGlyph>,
        /// 光栅流水线源色（见 fl-display/2 `glyph_run.source`）；旧版显示列表 JSON 不输出。
        #[serde(skip)]
        source: Option<[f32; 4]>,
    },
    /// 文本装饰线（下划线 / 删除线）。
    TextDecoration {
        x: f64,
        y: f64,
        width: f64,
        thickness: f64,
        color: [u8; 4],
        /// 光栅流水线源色（见 fl-display/2 `box.source`）；旧版显示列表 JSON 不输出。
        #[serde(skip)]
        source: Option<[f32; 4]>,
    },
}

/// 一帧完整文档的显示列表。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DisplayList {
    pub width: f64,
    pub height: f64,
    pub items: Vec<DisplayItem>,
}
