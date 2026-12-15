//! CSS Filter Effects 1 的 `filter`、Filter Effects 2 的 `backdrop-filter`，
//! Compositing and Blending 1 的 `mix-blend-mode` 与 `isolation`。
//!
//! 计算值保存在 [`Effects`]；绘制时由 [`frame_ops`] 转成 fl-display/2 `push_effect`
//! 的滤镜链。颜色函数沿用 `svg_color` 的矩阵（同一组 Blink 系数），
//! 全部是颜色矩阵时仍同步写入 `color_filters`，保留单幅 SVG 图片预着色的既有路径。
use super::{
    eval_length_px, split_top_level_ws, svg_color, CascadedColor, ComputedStyle, LengthContext,
};
use crate::dom::{DomTree, NodeId};
use crate::fragments::Rect;
use crate::frame::{BlendMode, DropShadow, FilterOp, Scene};
use std::fmt::Write;

/// 单个滤镜函数的计算值。长度为 CSS px。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FxFn {
    Matrix(svg_color::Matrix),
    /// 标准差。
    Blur(f64),
    /// 偏移、模糊半径与颜色；颜色为 `None` 时取 currentcolor。含 currentColor 的颜色函数
    /// （`Deferred`）与全精度颜色（`Exact`）同样在使用值阶段按 currentcolor 求值。
    DropShadow {
        offset: [f64; 2],
        blur: f64,
        color: Option<CascadedColor>,
    },
    /// 同文档 `<filter>` 的 id（不含 `#`）。外部文档引用记为空串，绘制时整条链按无效处理。
    Url(String),
}

/// 效果属性的计算值，均不继承。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Effects {
    pub(crate) filter: Vec<FxFn>,
    pub(crate) backdrop: Vec<FxFn>,
    pub(crate) blend: BlendMode,
    pub(crate) isolate: bool,
}

/// 把 `name(args) name(args)…` 拆成小写函数名与参数。括号按深度匹配，
/// 参数里可以有 `rgb(…)` 等嵌套函数。
fn functions(value: &str) -> Option<Vec<(String, &str)>> {
    let mut out = Vec::new();
    let mut rest = value.trim();
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let name = rest[..open].trim();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return None;
        }
        let mut depth = 0usize;
        let mut close = None;
        let mut quote = None;
        for (i, ch) in rest[open..].char_indices() {
            match (quote, ch) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(ch),
                (None, '(') => depth += 1,
                (None, ')') => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let close = close?;
        out.push((name.to_ascii_lowercase(), rest[open + 1..close].trim()));
        rest = rest[close + 1..].trim_start();
        if out.len() > 32 {
            return None;
        }
    }
    Some(out)
}

/// `drop-shadow( [ <color>? && <length>{2,3} ] )`。模糊半径不能为负。
fn drop_shadow(args: &str, ctx: LengthContext) -> Option<FxFn> {
    let mut color = None;
    let mut lengths = Vec::new();
    let mut closed = false;
    for token in split_top_level_ws(args) {
        if let Some(c) = CascadedColor::parse(token) {
            if color.replace(c).is_some() {
                return None;
            }
            closed = !lengths.is_empty();
            continue;
        }
        if closed || lengths.len() >= 3 {
            return None;
        }
        let px = eval_length_px(token, ctx)?;
        if !px.is_finite() {
            return None;
        }
        lengths.push(px);
    }
    if lengths.len() < 2 || lengths.get(2).is_some_and(|&b| b < 0.) {
        return None;
    }
    Some(FxFn::DropShadow {
        offset: [lengths[0], lengths[1]],
        blur: lengths.get(2).copied().unwrap_or(0.),
        color: color.filter(|c| *c != CascadedColor::Current),
    })
}

/// `<filter-value-list>`；`none` 为空表。任一函数无效则整条声明无效。
fn parse_list(value: &str, ctx: LengthContext) -> Option<Vec<FxFn>> {
    let lower = value.trim().to_ascii_lowercase();
    if matches!(lower.as_str(), "none" | "initial" | "unset") {
        return Some(Vec::new());
    }
    let mut list = Vec::new();
    for (name, args) in functions(value)? {
        list.push(match name.as_str() {
            "blur" => {
                let px = if args.is_empty() {
                    0.
                } else {
                    eval_length_px(args, ctx)?
                };
                if !px.is_finite() || px < 0. || args.ends_with('%') {
                    return None;
                }
                FxFn::Blur(px)
            }
            "drop-shadow" => drop_shadow(args, ctx)?,
            "url" => {
                let target = args.trim_matches(|c| c == '"' || c == '\'').trim();
                FxFn::Url(target.strip_prefix('#').unwrap_or("").to_owned())
            }
            _ => FxFn::Matrix(svg_color::matrix(&name, args)?),
        });
    }
    (!list.is_empty()).then_some(list)
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    value: &str,
    ctx: LengthContext,
) -> bool {
    let inherit = value.trim().eq_ignore_ascii_case("inherit");
    match key {
        "filter" => {
            if inherit {
                style.fx.filter.clone_from(&parent.fx.filter);
                style.color_filters.clone_from(&parent.color_filters);
            } else if let Some(list) = parse_list(value, ctx) {
                // 全是颜色矩阵时保留单幅 SVG 图片预着色的既有路径（svg_color::finish）。
                style.color_filters = list
                    .iter()
                    .map(|f| match f {
                        FxFn::Matrix(m) => Some(*m),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default();
                style.fx.filter = list;
            }
        }
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            if inherit {
                style.fx.backdrop.clone_from(&parent.fx.backdrop);
            } else if let Some(list) = parse_list(value, ctx) {
                style.fx.backdrop = list;
            }
        }
        "mix-blend-mode" => {
            if inherit {
                style.fx.blend = parent.fx.blend;
            } else if matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "initial" | "unset"
            ) {
                style.fx.blend = BlendMode::Normal;
            } else if let Some(mode) = BlendMode::parse(value.trim()) {
                style.fx.blend = mode;
            }
        }
        "isolation" => match value.trim().to_ascii_lowercase().as_str() {
            "isolate" => style.fx.isolate = true,
            "auto" | "initial" | "unset" => style.fx.isolate = false,
            "inherit" => style.fx.isolate = parent.fx.isolate,
            _ => {}
        },
        _ => return false,
    }
    true
}

impl ComputedStyle {
    /// 任一效果属性生效：建立层叠上下文，并在绘制帧里占一个 `push_effect` 图层。
    pub(crate) fn has_effect_layer(&self) -> bool {
        !self.fx.filter.is_empty() || self.has_outer_effect()
    }

    /// 需要在 clip-path 之外合成的部分：背景滤镜、混合模式与隔离组。
    pub(crate) fn has_outer_effect(&self) -> bool {
        !self.fx.backdrop.is_empty() || self.fx.blend != BlendMode::Normal || self.fx.isolate
    }
}

/// 按树序找第一个 id 等于 `id` 的元素（getElementById 语义），它必须是 `<filter>`。
fn find_filter(dom: &DomTree, id: &str) -> Option<NodeId> {
    let mut stack: Vec<NodeId> = dom.document_element().into_iter().collect();
    while let Some(node) = stack.pop() {
        if dom.tag_name(node).is_some() && dom.attr(node, "id") == Some(id) {
            return (dom.tag_name(node) == Some("filter")).then_some(node);
        }
        stack.extend(dom.node(node).children.iter().rev());
    }
    None
}

fn escape(out: &mut String, value: &str) {
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

/// 序列化 `<filter>` 及其图元子树。只放行滤镜属性，名字恢复 SVG 大小写；
/// `feImage` 等可能引用外部资源的元素不随滤镜输出。
fn serialize(dom: &DomTree, node: NodeId, depth: usize, out: &mut String) -> bool {
    use crate::inline_svg::{attribute, is_filter_primitive, svg_tag};
    if depth > 16 || out.len() > crate::images::MAX_BYTES / 4 {
        return false;
    }
    let Some(tag) = dom.tag_name(node) else {
        return true;
    };
    if depth > 0 && !is_filter_primitive(tag) {
        return true;
    }
    let Some(name) = svg_tag(tag) else {
        return true;
    };
    out.push('<');
    out.push_str(name);
    if depth == 0 {
        out.push_str(" id=\"fl-filter\"");
    }
    if let crate::dom::NodeKind::Element { attrs, .. } = &dom.node(node).kind {
        for (key, value) in attrs {
            // 结构属性用内联 SVG 的同一张白名单恢复大小写；滤镜相关的呈现属性原样写出。
            let attr_name = match key.as_str() {
                "href" => continue,
                "flood-color"
                | "flood-opacity"
                | "lighting-color"
                | "color-interpolation-filters" => key.as_str(),
                _ => match attribute(key, false) {
                    Some(n) => n,
                    None => continue,
                },
            };
            write!(out, " {attr_name}=\"").unwrap();
            escape(out, value);
            out.push('"');
        }
    }
    out.push('>');
    for &child in &dom.node(node).children {
        if !serialize(dom, child, depth + 1, out) {
            return false;
        }
    }
    write!(out, "</{name}>").unwrap();
    true
}

/// 生成 `Svg` 滤镜资源：滤镜作用在原点处、大小等于边框盒的透明矩形上，
/// 使 objectBoundingBox 单位与 userSpaceOnUse 坐标都以边框盒为参照（Filter Effects 1 §5）。
fn svg_resource(dom: &DomTree, id: &str, rect: Rect) -> Option<String> {
    if id.is_empty() || !(rect.width > 0. && rect.height > 0.) {
        return None;
    }
    let node = find_filter(dom, id)?;
    let mut defs = String::new();
    if !serialize(dom, node, 0, &mut defs) {
        return None;
    }
    let xml = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><defs>{defs}</defs><rect width="{w}" height="{h}" fill="#000" fill-opacity="0" filter="url(#fl-filter)"/></svg>"##,
        w = rect.width,
        h = rect.height,
    );
    let mut url = String::from("data:image/svg+xml,");
    for byte in xml.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            write!(url, "%{byte:02X}").unwrap();
        }
    }
    Some(url)
}

/// 把计算值转换为绘制帧的滤镜链。`url()` 指向不存在的对象或非 `<filter>` 元素时，
/// 按 Filter Effects 1 §5「整条滤镜链被忽略」返回空表。
pub(crate) fn frame_ops(
    list: &[FxFn],
    current: [u8; 4],
    dom: &DomTree,
    rect: Rect,
    scene: &mut Scene,
) -> Vec<FilterOp> {
    let mut ops = Vec::with_capacity(list.len());
    for f in list {
        match f {
            FxFn::Matrix(m) => ops.push(FilterOp::Matrix { values: m.to_vec() }),
            FxFn::Blur(px) => {
                if *px > 0. {
                    ops.push(FilterOp::Blur {
                        std_dev: [*px, *px],
                    });
                }
            }
            FxFn::DropShadow {
                offset,
                blur,
                color,
            } => {
                let color = color.map_or(current, |c| c.resolve(current));
                // 全透明投影与原图合并后不改变像素。
                if color[3] != 0 {
                    ops.push(FilterOp::DropShadow {
                        shadow: DropShadow {
                            offset: *offset,
                            blur: *blur,
                            color,
                        },
                    });
                }
            }
            FxFn::Url(id) => {
                let Some(url) = svg_resource(dom, id, rect) else {
                    return Vec::new();
                };
                let resource = scene
                    .images
                    .iter()
                    .position(|v| *v == url)
                    .unwrap_or_else(|| {
                        scene.images.push(url);
                        scene.images.len() - 1
                    });
                ops.push(FilterOp::Svg {
                    resource,
                    origin: [rect.x, rect.y],
                });
            }
        }
    }
    ops
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> LengthContext {
        LengthContext {
            em: 16.,
            root_fs: 16.,
            viewport_w: 360.,
            viewport_h: 640.,
            percent_base: None,
        }
    }

    #[test]
    fn mixed_list_keeps_order_and_nested_colors() {
        let list = parse_list(
            "blur(2px) drop-shadow(rgb(10, 20, 30) 1px 2px 3px) invert(1) url('#f')",
            ctx(),
        )
        .unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0], FxFn::Blur(2.));
        assert_eq!(
            list[1],
            FxFn::DropShadow {
                offset: [1., 2.],
                blur: 3.,
                // `rgb()` 与 Blink 一样以单精度 srgb-legacy 分量保留（`ColorFunctionParser` 经
                // `Color::FromColorSpace(kSRGBLegacy, …)` 构造），不先量化成 8 位。
                color: Some(CascadedColor::Exact(
                    super::super::color_space::Color::from_rgba8([10, 20, 30, 255])
                )),
            }
        );
        assert!(matches!(list[2], FxFn::Matrix(_)));
        assert_eq!(list[3], FxFn::Url("f".into()));
    }

    #[test]
    fn invalid_functions_reject_the_whole_declaration() {
        for css in [
            "blur(-1px)",
            "blur(10%)",
            "drop-shadow(1px)",
            "drop-shadow(1px 2px -3px)",
            "invert(1) junk",
            "sepia(1",
        ] {
            assert!(parse_list(css, ctx()).is_none(), "{css}");
        }
        assert_eq!(parse_list("none", ctx()), Some(Vec::new()));
    }
}
