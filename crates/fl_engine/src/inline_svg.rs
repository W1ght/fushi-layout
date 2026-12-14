//! 内联 SVG 与 HTML 布局的边界。只把受支持的矢量元素和图形属性送入 usvg；
//! 样式脚本、外部图片、外部链接等都不随图形进入显示列表。
use crate::dom::{DomTree, NodeId, NodeKind};
use crate::fragments::Rect;
use crate::images::{svg_tree, MAX_BYTES};
use crate::style::{ComputedStyle, Display};
use resvg::usvg;
use std::collections::BTreeMap;
use std::fmt::Write;

pub(crate) fn content_box(rect: Rect, style: &ComputedStyle) -> Rect {
    let [t, r, b, l] = style.border_width;
    let [pt, pr, pb, pl] = style.padding;
    Rect {
        x: rect.x + l + pl,
        y: rect.y + t + pt,
        width: (rect.width - l - r - pl - pr).max(0.),
        height: (rect.height - t - b - pt - pb).max(0.),
    }
}

pub(crate) fn layout(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    rects: &mut BTreeMap<NodeId, Rect>,
) -> BTreeMap<NodeId, String> {
    // 只处理已参与 HTML 排版的最外层 svg，内层 svg 有自己的坐标转换。
    let roots: Vec<_> = rects
        .iter()
        .filter_map(|(&id, &rect)| (dom.tag_name(id) == Some("svg")).then_some((id, rect)))
        .collect();
    let mut sources = BTreeMap::new();
    for (id, rect) in roots {
        let style = &styles[&id];
        let viewport = content_box(rect, style);
        if viewport.width <= 0. || viewport.height <= 0. {
            continue;
        }
        let [r, g, b, _] = style.color;
        let mut xml = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}" color="rgb({r},{g},{b})""#,
            viewport.width, viewport.height
        );
        if !serialize(dom, styles, id, 0, &mut xml) {
            continue;
        }
        let Ok(tree) = svg_tree(&xml) else {
            continue;
        };
        collect(tree.root(), viewport, rects);
        // data URL 的 # 与 % 会被解码器解释，须先编码；不允许原始 XML 破坏 URL 边界。
        let mut url = String::from("data:image/svg+xml,");
        for byte in xml.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                url.push(char::from(byte));
            } else {
                write!(url, "%{byte:02X}").unwrap();
            }
        }
        sources.insert(id, url);
    }
    sources
}

fn collect(group: &usvg::Group, viewport: Rect, rects: &mut BTreeMap<NodeId, Rect>) {
    for node in group.children() {
        // 取不含描边的对象边界，保留 SVG 浮点精度；不能再次取整为 HTML 的 LayoutUnit。
        if let Ok(id) = node.id().parse::<NodeId>() {
            // getBoundingClientRect 变换本地包围盒的四角。旋转后不能再取曲线
            // 的紧包围盒，否则倾斜边缘在目标坐标中的投影会丢失一段。
            let bbox = node
                .bounding_box()
                .transform(node.abs_transform())
                .unwrap_or_else(|| node.abs_bounding_box());
            rects.insert(
                id,
                Rect {
                    x: viewport.x + f64::from(bbox.x()),
                    y: viewport.y + f64::from(bbox.y()),
                    width: f64::from(bbox.width()),
                    height: f64::from(bbox.height()),
                },
            );
        }
        if let usvg::Node::Group(g) = node {
            collect(g, viewport, rects);
        }
    }
}

fn serialize(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    id: NodeId,
    depth: usize,
    xml: &mut String,
) -> bool {
    if depth >= 128 || xml.len() > MAX_BYTES {
        return false;
    }
    let NodeKind::Element { tag, attrs } = &dom.node(id).kind else {
        return true;
    };
    if depth > 0 {
        if !matches!(
            tag.as_str(),
            "svg" | "g" | "path" | "rect" | "circle" | "ellipse" | "polygon" | "polyline" | "line"
        ) || styles.get(&id).is_some_and(|s| s.display == Display::None)
        {
            return true;
        }
        write!(xml, "<{tag} id=\"{id}\"").unwrap();
    }
    for (key, value) in attrs {
        let Some(name) = attribute(key, depth == 0) else {
            continue;
        };
        attr(xml, name, value);
    }
    if let Some(css) = attrs.get("style") {
        let mut props = String::new();
        for pair in css.split(';') {
            let Some((key, value)) = pair.split_once(':') else {
                continue;
            };
            let k = key.trim().to_ascii_lowercase();
            if matches!(
                k.as_str(),
                "fill"
                    | "fill-rule"
                    | "fill-opacity"
                    | "stroke"
                    | "stroke-linecap"
                    | "stroke-linejoin"
                    | "stroke-width"
                    | "stroke-opacity"
                    | "color"
                    | "visibility"
            ) {
                write!(props, "{k}:{};", value.trim()).unwrap();
            }
        }
        if !props.is_empty() {
            attr(xml, "style", &props);
        }
    }
    xml.push('>');
    for &child in &dom.node(id).children {
        if !serialize(dom, styles, child, depth + 1, xml) {
            return false;
        }
    }
    write!(xml, "</{tag}>").unwrap();
    xml.len() <= MAX_BYTES - 16
}

fn attr(xml: &mut String, name: &str, value: &str) {
    write!(xml, " {name}=\"").unwrap();
    for ch in value.chars() {
        match ch {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '"' => xml.push_str("&quot;"),
            _ => xml.push(ch),
        }
    }
    xml.push('"');
}

fn attribute(name: &str, root: bool) -> Option<&str> {
    match name {
        "viewbox" => Some("viewBox"),
        "preserveaspectratio" => Some("preserveAspectRatio"),
        "x" | "y" | "width" | "height" | "opacity" | "color" if !root => Some(name),
        "transform" | "d" | "points" | "cx" | "cy" | "r" | "rx" | "ry" | "x1" | "x2" | "y1"
        | "y2" | "fill" | "fill-rule" | "fill-opacity" | "stroke" | "stroke-linecap"
        | "stroke-linejoin" | "stroke-width" | "stroke-opacity" | "stroke-dasharray"
        | "stroke-dashoffset" | "visibility" => Some(name),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        images::Image,
        pipeline::{render_frame, Axes},
        style::MatrixInjection,
        RenderOptions,
    };
    use std::path::Path;

    #[test]
    fn transformed_path_and_content_viewport_share_pixels() {
        let opts = RenderOptions {
            case_id: "unit/svg.html".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
        };
        let html = r##"<!doctype html><style>
        body {margin:0}body::after{content:"";display:block}
        svg {display:block; width:100px; height:60px; border:2px solid red; padding:3px; color:#008000}
        </style><body><svg viewBox="0 0 30 30" fill="currentColor">
          <g transform="translate(2 3)"><path d="M1 2h8v5H1z" onclick="forbidden()"/></g>
          <image href="file:///blocked.png"/>
        </svg></body>"##;
        let (out, _, frame) = render_frame(
            DomTree::parse(html),
            Path::new("."),
            &opts,
            &Axes::default(),
        )
        .unwrap();
        let svg = &out.layout_dump.root.children[1].children[0];
        let path = &svg.children[0].children[0];
        assert_eq!(path.tag, "path");
        // 内容宽 100、高 60，meet 等比放大两倍，左右各留 20。
        assert_eq!(path.rect.x, svg.rect.x + 5. + 20. + 6.);
        assert_eq!(path.rect.y, svg.rect.y + 5. + 10.);
        assert_eq!((path.rect.width, path.rect.height), (16., 10.));
        assert_eq!(frame.images.len(), 1);
        assert!(!frame.images[0].contains("blocked"));
        assert!(!frame.images[0].contains("forbidden"));
        let pixels = Image::from_data_url(&frame.images[0])
            .unwrap()
            .rasterize(100, 60)
            .unwrap();
        assert_eq!(pixels.pixel(28, 12).unwrap().green(), 128);
        assert_eq!(pixels.pixel(10, 12).unwrap().alpha(), 0);
    }
}
