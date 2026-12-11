//! L1 布局树转储格式（`fl-tree/1`）。
//!
//! 参考端（`conformance/reference/extract.mjs` 驱动的 Chromium / WebKit）和被测端
//! （fushi-layout 引擎）都导出这个格式，`fl_conformance` 只比较这个格式。
//! 改这里就是改公共契约：必须同时改 `extract.mjs`、升 [`SCHEMA`]，并在 PR 里说明。
//!
//! 坐标一律是 CSS px（f64），原点在视口左上角，与 `getBoundingClientRect` 一致。

use serde::{Deserialize, Serialize};

/// 格式版本号；两端不一致时对照直接判失败，不做兼容猜测。
pub const SCHEMA: &str = "fl-tree/1";

/// 一次渲染（一个用例 × 一个矩阵组合）的完整转储。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutDump {
    pub schema: String,
    pub meta: DumpMeta,
    pub root: BoxNode,
}

/// 渲染环境。对照前先核对两端 `meta` 的矩阵参数一致，否则比较没有意义。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DumpMeta {
    /// 产出引擎，如 `chromium/131.0.6778.85`、`fushi-layout/0.1.0`。
    pub engine: String,
    /// 用例 id：相对 `conformance/corpus/` 的路径。
    pub case_id: String,
    /// 矩阵组合 id（见 `conformance/matrix.toml` 与 `docs/matrix-injection.md`）：始终包含全部
    /// 7 个维度，未指定的取默认值，形如
    /// `w<宽>-h<高>-dpr<dpr>-f<字号>-lh<行高>-<hor|vrl|vlr>-<主题>-s<UI 缩放>`，
    /// 例如 `w360-h640-dpr2-f16-lhnormal-hor-light-s1`。
    ///
    /// 交互步骤后缀（`docs/interaction-steps.md`，Issue #19）：用例声明了
    /// `<script type="application/fl-steps">` 时，`load` 后的初始态用上面的 id 本身（与无步骤
    /// 用例相同、不加后缀），执行第 k 步（k 从 1 起）之后的状态用 `<矩阵组合 id>-step<k>`，
    /// 例如 `w360-h640-dpr2-f16-lhnormal-hor-light-s1-step1`。两端按同一步骤序列各自导出，
    /// 再按相同的 `variant` 两两比对。
    pub variant: String,
    pub viewport: Size,
    pub device_pixel_ratio: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// 一个元素盒子。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoxNode {
    /// 元素路径：从 `<html>` 起每层取「在父元素的元素子节点里的下标」，用 `/` 连接，
    /// 根是空串。两端解析同一份 HTML，路径天然一致，不依赖 id / class。
    pub path: String,
    /// 小写标签名。
    pub tag: String,
    /// border box。
    pub rect: Rect,
    /// 按文档顺序排列的直接文本子节点。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<TextRun>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<BoxNode>,
}

/// 一个 DOM 文本节点里每个字素簇的位置。断行、字距、bidi 重排、ruby 对齐的错误
/// 都会体现为某个字素簇的矩形不一致。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextRun {
    /// 该文本节点在父元素所有子节点（含文本节点）里的下标。
    pub node_index: u32,
    pub clusters: Vec<Cluster>,
}

/// 一个扩展字素簇（UAX #29）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cluster {
    /// 在文本节点数据里的 UTF-16 起始偏移（与 DOM Range 一致）。
    pub offset: u32,
    pub text: String,
    /// 不可见（被折叠的空白、`display:none` 的祖先）时为空。
    /// 一般只有一个矩形；落在断行点上的软连字符等可能有多个。
    pub rects: Vec<Rect>,
}

impl LayoutDump {
    /// 从 JSON 解析，并拒绝格式版本不符的转储。
    pub fn from_json(text: &str) -> Result<LayoutDump, String> {
        let dump: LayoutDump =
            serde_json::from_str(text).map_err(|e| format!("转储 JSON 无法解析：{e}"))?;
        if dump.schema != SCHEMA {
            return Err(format!(
                "转储格式版本 {} 与本工具的 {SCHEMA} 不一致",
                dump.schema
            ));
        }
        Ok(dump)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("LayoutDump 序列化不会失败")
    }
}
