//! HTML 表格元素的呈现提示（HTML §15.3.8 Tables，Blink `HTMLTableElement`、
//! `HTMLTableCellElement`、`HTMLTablePartElement`、`HTMLTableColElement` 的
//! `CollectStyleForPresentationAttribute` 与 `AdditionalCellStyle`），以及 `<img align>`
//! （HTML §15.4.3，Blink `HTMLImageElement::CollectStyleForPresentationAttribute`）。
//!
//! 提示按作者来源、特异性为零、排在全部作者样式之前参与级联，所以任何作者声明都能覆盖。

use crate::dom::{DomTree, NodeId};

/// HTML「非负整数」解析：跳过前导空白，读取十进制数字。
fn non_negative_integer(raw: &str) -> Option<u32> {
    let digits: String = raw
        .trim_start()
        .trim_start_matches('+')
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// HTML「尺寸值」解析：整数或带小数的像素，结尾带 `%` 时为百分比。返回 CSS 文本。
fn dimension(raw: &str) -> Option<String> {
    let s = raw.trim_start();
    let len = s
        .char_indices()
        .take_while(|&(_, c)| c.is_ascii_digit() || c == '.')
        .last()
        .map(|(i, c)| i + c.len_utf8())?;
    let number: f64 = s[..len].trim_end_matches('.').parse().ok()?;
    if s[len..].starts_with('%') {
        Some(format!("{number}%"))
    } else {
        Some(format!("{number}px"))
    }
}

/// 尺寸提示里的 0 被 Blink 忽略（`HTMLTableCellElement` 与 `HTMLTableElement` 的 width）。
fn non_zero_dimension(raw: &str) -> Option<String> {
    let value = dimension(raw)?;
    (value != "0px" && value != "0%").then_some(value)
}

/// 旧式颜色属性：六位裸十六进制补 `#`，其余交给 CSS 颜色解析。
fn legacy_color(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("transparent") {
        return None;
    }
    if matches!(value.len(), 3 | 6) && value.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(format!("#{value}"));
    }
    Some(value.to_owned())
}

fn tag(dom: &DomTree, id: NodeId) -> Option<&str> {
    dom.tag_name(id)
}

/// 单元格所在的 `<table>`：沿父链跨过行与行组，遇到其他元素即停止。
fn owning_table(dom: &DomTree, cell: NodeId) -> Option<NodeId> {
    let mut current = dom.node(cell).parent?;
    for _ in 0..3 {
        match tag(dom, current)? {
            "table" => return Some(current),
            "tr" | "tbody" | "thead" | "tfoot" => current = dom.node(current).parent?,
            _ => return None,
        }
    }
    None
}

/// 表格 `border` 属性的像素值：空值按 1，非法值按 0（Blink `ParseBorderWidthAttribute`）。
fn table_border(dom: &DomTree, table: NodeId) -> Option<u32> {
    let raw = dom.attr(table, "border")?;
    if raw.trim().is_empty() {
        return Some(1);
    }
    Some(non_negative_integer(raw).unwrap_or(0))
}

fn push_align(out: &mut Vec<(&'static str, String)>, raw: Option<&str>) {
    let Some(raw) = raw else { return };
    let value = match raw.trim().to_ascii_lowercase().as_str() {
        // Blink 映射为 -webkit-left / right / center（同时影响块级子盒的对齐）；
        // 引擎尚无这组取值，先按文字对齐处理。
        "left" => "left",
        "right" => "right",
        "center" | "middle" => "center",
        "justify" => "justify",
        _ => return,
    };
    out.push(("text-align", value.to_owned()));
}

fn push_valign(out: &mut Vec<(&'static str, String)>, raw: Option<&str>) {
    let Some(raw) = raw else { return };
    let value = match raw.trim().to_ascii_lowercase().as_str() {
        "top" => "top",
        "middle" | "center" => "middle",
        "bottom" => "bottom",
        "baseline" => "baseline",
        _ => return,
    };
    out.push(("vertical-align", value.to_owned()));
}

fn push_background(out: &mut Vec<(&'static str, String)>, dom: &DomTree, id: NodeId) {
    if let Some(color) = dom.attr(id, "bgcolor").and_then(legacy_color) {
        out.push(("background-color", color));
    }
}

/// 元素的呈现提示声明（属性名、CSS 值），按声明顺序应用。
pub(super) fn hints(dom: &DomTree, id: NodeId) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    let Some(name) = tag(dom, id) else {
        return out;
    };
    match name {
        "table" => {
            if let Some(w) = dom.attr(id, "width").and_then(non_zero_dimension) {
                out.push(("width", w));
            }
            if let Some(h) = dom.attr(id, "height").and_then(dimension) {
                out.push(("height", h));
            }
            if let Some(spacing) = dom.attr(id, "cellspacing").and_then(non_negative_integer) {
                out.push(("border-spacing", format!("{spacing}px")));
            }
            if let Some(border) = table_border(dom, id) {
                out.push(("border-width", format!("{border}px")));
                if border > 0 {
                    out.push(("border-style", "outset".to_owned()));
                }
            }
            match dom
                .attr(id, "align")
                .map(|a| a.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("center") => {
                    out.push(("margin-inline-start", "auto".to_owned()));
                    out.push(("margin-inline-end", "auto".to_owned()));
                }
                Some("left") => out.push(("float", "left".to_owned())),
                Some("right") => out.push(("float", "right".to_owned())),
                _ => {}
            }
            push_background(&mut out, dom, id);
        }
        "td" | "th" => {
            // 来自所属表格的单元格提示（AdditionalCellStyle）先于单元格自身的属性。
            if let Some(table) = owning_table(dom, id) {
                if table_border(dom, table).is_some_and(|b| b > 0) {
                    out.push(("border-width", "1px".to_owned()));
                    out.push(("border-style", "inset".to_owned()));
                    out.push(("border-color", "inherit".to_owned()));
                }
                if let Some(padding) = dom
                    .attr(table, "cellpadding")
                    .and_then(non_negative_integer)
                {
                    out.push(("padding", format!("{padding}px")));
                }
            }
            if let Some(w) = dom.attr(id, "width").and_then(non_zero_dimension) {
                out.push(("width", w));
            }
            if let Some(h) = dom.attr(id, "height").and_then(non_zero_dimension) {
                out.push(("height", h));
            }
            if dom.attr(id, "nowrap").is_some() {
                out.push(("white-space", "nowrap".to_owned()));
            }
            push_align(&mut out, dom.attr(id, "align"));
            push_valign(&mut out, dom.attr(id, "valign"));
            push_background(&mut out, dom, id);
        }
        "tr" | "tbody" | "thead" | "tfoot" => {
            if name == "tr" {
                if let Some(h) = dom.attr(id, "height").and_then(dimension) {
                    out.push(("height", h));
                }
            }
            push_align(&mut out, dom.attr(id, "align"));
            push_valign(&mut out, dom.attr(id, "valign"));
            push_background(&mut out, dom, id);
        }
        // Blink `HTMLImageElement::CollectStyleForPresentationAttribute` 的 align 分支
        // （`HTMLElement::ApplyAlignmentAttributeToStyle`）：left / right 为浮动并顶端对齐，
        // 其余取值映射到 vertical-align。middle / center 对应的 `-webkit-baseline-middle`
        // 引擎尚未实现，不产出声明。
        "img" => {
            if let Some(align) = dom.attr(id, "align") {
                let a = align.to_ascii_lowercase();
                let (float, valign) = match a.as_str() {
                    "absmiddle" | "abscenter" => (None, Some("middle")),
                    "absbottom" => (None, Some("bottom")),
                    "left" => (Some("left"), Some("top")),
                    "right" => (Some("right"), Some("top")),
                    "top" => (None, Some("top")),
                    "bottom" => (None, Some("baseline")),
                    "texttop" => (None, Some("text-top")),
                    _ => (None, None),
                };
                if let Some(f) = float {
                    out.push(("float", f.to_owned()));
                }
                if let Some(v) = valign {
                    out.push(("vertical-align", v.to_owned()));
                }
            }
        }
        "col" | "colgroup" => {
            if let Some(w) = dom.attr(id, "width").and_then(dimension) {
                out.push(("width", w));
            }
            push_align(&mut out, dom.attr(id, "align"));
            push_valign(&mut out, dom.attr(id, "valign"));
            push_background(&mut out, dom, id);
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimension_keeps_percent_and_pixels() {
        assert_eq!(dimension(" 50%").as_deref(), Some("50%"));
        assert_eq!(dimension("120").as_deref(), Some("120px"));
        assert_eq!(dimension("12.5px").as_deref(), Some("12.5px"));
        assert_eq!(dimension("abc"), None);
        assert_eq!(non_zero_dimension("0"), None);
    }

    #[test]
    fn cell_hints_follow_table_attributes() {
        let dom = DomTree::parse(
            "<table border cellpadding=4><tr><td width=30 valign=top bgcolor=ff0000>x</td></tr></table>",
        );
        let td = (0..dom.nodes.len())
            .find(|&i| dom.tag_name(i) == Some("td"))
            .unwrap();
        let keys: Vec<_> = hints(&dom, td);
        assert!(keys.contains(&("border-style", "inset".to_owned())));
        assert!(keys.contains(&("padding", "4px".to_owned())));
        assert!(keys.contains(&("width", "30px".to_owned())));
        assert!(keys.contains(&("vertical-align", "top".to_owned())));
        assert!(keys.contains(&("background-color", "#ff0000".to_owned())));
    }
}
