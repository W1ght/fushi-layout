//! 只依赖 [`Tree`] 接口的元素谓词（HTML Living Standard §4.16「伪类」与 Blink 对应实现）。
//!
//! 静态排版没有用户输入：表单控件的「值」取自内容属性（`value` / `checked` / `selected`）
//! 与 `<textarea>` 的子文本，与 Chrome 首次加载、未经交互时的状态一致。

use crate::ast::{Compound, Dir, NthKind, PseudoClass};

/// 两个 DOM 实现共用的只读树接口。
pub trait Tree {
    type Id: Copy + Eq;

    /// 父节点（文档节点也算；根元素的父节点是文档）。
    fn parent(&self, id: Self::Id) -> Option<Self::Id>;
    /// 子节点（含文本与注释）。
    fn children(&self, id: Self::Id) -> &[Self::Id];
    /// 元素本地名；非元素返回 `None`。
    fn local_name(&self, id: Self::Id) -> Option<&str>;
    /// 元素属性值。
    fn attr(&self, id: Self::Id, name: &str) -> Option<&str>;
    /// 文本节点的数据；其余返回 `None`。
    fn text(&self, id: Self::Id) -> Option<&str>;
    /// 元素是否在 HTML 命名空间（SVG / MathML 外来元素返回假）。默认按常见外来根名推断。
    fn is_html_element(&self, id: Self::Id) -> bool {
        let mut cur = Some(id);
        while let Some(n) = cur {
            match self.local_name(n) {
                Some("svg") | Some("math") => return false,
                Some("foreignObject") | Some("annotation-xml") if n != id => return true,
                _ => {}
            }
            cur = self.parent(n);
        }
        true
    }

    fn is_element(&self, id: Self::Id) -> bool {
        self.local_name(id).is_some()
    }

    /// 父元素（父节点是文档时返回 `None`）。
    fn parent_element(&self, id: Self::Id) -> Option<Self::Id> {
        self.parent(id).filter(|&p| self.is_element(p))
    }
}

/// HTML 文档里按 ASCII 大小写不敏感比较值的属性（HTML §4.16.2「Case-sensitivity of selectors」
/// 列出的遗留表，与 Blink `kCaseInsensitiveAttributeSet` 相同）。
pub fn legacy_case_insensitive_attr(name: &str) -> bool {
    matches!(
        name,
        "accept"
            | "accept-charset"
            | "align"
            | "alink"
            | "axis"
            | "bgcolor"
            | "charset"
            | "checked"
            | "clear"
            | "codetype"
            | "color"
            | "compact"
            | "declare"
            | "defer"
            | "dir"
            | "direction"
            | "disabled"
            | "enctype"
            | "face"
            | "frame"
            | "hreflang"
            | "http-equiv"
            | "lang"
            | "language"
            | "link"
            | "media"
            | "method"
            | "multiple"
            | "nohref"
            | "noresize"
            | "noshade"
            | "nowrap"
            | "readonly"
            | "rel"
            | "rev"
            | "rules"
            | "scope"
            | "scrolling"
            | "selected"
            | "shape"
            | "target"
            | "text"
            | "type"
            | "valign"
            | "valuetype"
            | "vlink"
    )
}

fn element_children<'a, T: Tree>(t: &'a T, id: T::Id) -> impl Iterator<Item = T::Id> + 'a {
    t.children(id).iter().copied().filter(move |&c| t.is_element(c))
}

/// 元素在元素兄弟中的 `(1 起序号, 元素兄弟总数)`；按 `kind` 只计同类型、从后往前或带 `of S` 过滤。
/// `filter` 为真才计入（`of S`）；元素自身不满足 `filter` 时返回 `None`。
pub fn nth_position<T: Tree>(
    t: &T,
    id: T::Id,
    kind: NthKind,
    filter: &dyn Fn(T::Id) -> bool,
) -> Option<i64> {
    if !filter(id) {
        return None;
    }
    let parent = t.parent(id)?;
    let tag = t.local_name(id)?;
    let of_type = matches!(kind, NthKind::OfType | NthKind::LastOfType);
    let reverse = matches!(kind, NthKind::LastChild | NthKind::LastOfType);
    let sibs: Vec<T::Id> = element_children(t, parent)
        .filter(|&s| (!of_type || t.local_name(s) == Some(tag)) && (s == id || filter(s)))
        .collect();
    let pos = sibs.iter().position(|&s| s == id)?;
    Some(if reverse {
        (sibs.len() - pos) as i64
    } else {
        pos as i64 + 1
    })
}

// ---------------------------------------------------------------- 语言

/// 元素的语言（`lang` / `xml:lang` 沿祖先继承，小写）。空字符串表示显式「未知」。
pub fn lang_of<T: Tree>(t: &T, id: T::Id) -> Option<String> {
    let mut cur = Some(id);
    while let Some(n) = cur {
        if t.is_element(n) {
            if let Some(l) = t.attr(n, "xml:lang").or_else(|| t.attr(n, "lang")) {
                return Some(l.trim().to_ascii_lowercase());
            }
        }
        cur = t.parent(n);
    }
    None
}

/// Selectors 4 §7.2 / RFC 4647 §3.3.2 扩展过滤：语言标签 `tag` 是否匹配范围 `range`（均已小写）。
pub fn lang_matches(tag: &str, range: &str) -> bool {
    if range.is_empty() {
        // `:lang("")` 匹配语言显式为空的元素。
        return tag.is_empty();
    }
    if tag.is_empty() {
        return false;
    }
    let mut r = range.split('-');
    let mut g = tag.split('-');
    let (Some(r0), Some(g0)) = (r.next(), g.next()) else {
        return false;
    };
    if r0 != "*" && r0 != g0 {
        return false;
    }
    let mut cur_g = g.next();
    for sub in r {
        if sub == "*" {
            continue;
        }
        loop {
            match cur_g {
                None => return false,
                Some(x) if x == sub => {
                    cur_g = g.next();
                    break;
                }
                // 单字符子标签（扩展 / 私用）之后不再跳过。
                Some(x) if x.len() == 1 => return false,
                Some(_) => cur_g = g.next(),
            }
        }
    }
    true
}

// ---------------------------------------------------------------- 方向性

/// HTML §3.2.6.4「方向性」：`dir` 属性、`dir=auto` 的首个强字符、`<bdi>` 默认 auto、
/// 继承自父元素；根元素默认 `ltr`。
pub fn directionality<T: Tree>(t: &T, id: T::Id) -> Dir {
    let mut cur = Some(id);
    while let Some(n) = cur {
        if !t.is_element(n) {
            cur = t.parent(n);
            continue;
        }
        let tag = t.local_name(n).unwrap_or("");
        let dir = t.attr(n, "dir").map(|d| d.trim().to_ascii_lowercase());
        match dir.as_deref() {
            Some("ltr") => return Dir::Ltr,
            Some("rtl") => return Dir::Rtl,
            Some("auto") => return auto_direction(t, n).unwrap_or(Dir::Ltr),
            _ => {
                if tag == "bdi" {
                    return auto_direction(t, n).unwrap_or(Dir::Ltr);
                }
                // 未设 dir 的 `<input type=tel|email|url|password>` 等仍继承父元素。
            }
        }
        cur = t.parent_element(n);
    }
    Dir::Ltr
}

/// `dir=auto` 的文本方向：表单文本控件看值，其余看后代文本里首个强方向字符
/// （跳过 `bdi`、`script`、`style`、`textarea`、自带 `dir` 属性的后代）。
fn auto_direction<T: Tree>(t: &T, id: T::Id) -> Option<Dir> {
    match t.local_name(id) {
        Some("textarea") => return strong_dir(&text_content(t, id)),
        Some("input") => return strong_dir(t.attr(id, "value").unwrap_or("")),
        _ => {}
    }
    first_strong_in(t, id)
}

/// 树序找首个强方向字符（显式栈，深 DOM 不耗尽调用栈）。
fn first_strong_in<T: Tree>(t: &T, id: T::Id) -> Option<Dir> {
    let mut stack: Vec<T::Id> = t.children(id).iter().rev().copied().collect();
    while let Some(n) = stack.pop() {
        if let Some(s) = t.text(n) {
            if let Some(d) = strong_dir(s) {
                return Some(d);
            }
        } else if let Some(tag) = t.local_name(n) {
            if matches!(tag, "bdi" | "script" | "style" | "textarea") || t.attr(n, "dir").is_some()
            {
                continue;
            }
            stack.extend(t.children(n).iter().rev().copied());
        }
    }
    None
}

fn strong_dir(s: &str) -> Option<Dir> {
    use unicode_bidi::BidiClass;
    s.chars().find_map(|c| match unicode_bidi::bidi_class(c) {
        BidiClass::L => Some(Dir::Ltr),
        BidiClass::R | BidiClass::AL => Some(Dir::Rtl),
        _ => None,
    })
}

/// 后代文本节点按树序拼接（`textContent`）。
pub fn text_content<T: Tree>(t: &T, id: T::Id) -> String {
    let mut out = String::new();
    collect_text(t, id, &mut out);
    out
}

fn collect_text<T: Tree>(t: &T, id: T::Id, out: &mut String) {
    let mut stack: Vec<T::Id> = t.children(id).iter().rev().copied().collect();
    while let Some(n) = stack.pop() {
        if let Some(s) = t.text(n) {
            out.push_str(s);
        } else if t.is_element(n) {
            stack.extend(t.children(n).iter().rev().copied());
        }
    }
}

// ---------------------------------------------------------------- 结构

/// CSS `:empty`：没有元素子节点，也没有非空文本子节点（注释与处理指令不算）。
pub fn is_empty<T: Tree>(t: &T, id: T::Id) -> bool {
    t.children(id).iter().all(|&c| {
        if t.is_element(c) {
            return false;
        }
        t.text(c).is_none_or(str::is_empty)
    })
}

/// Sizzle `:empty`：任何元素或文本子节点（含空文本）都算内容。
pub fn sizzle_is_empty<T: Tree>(t: &T, id: T::Id) -> bool {
    t.children(id)
        .iter()
        .all(|&c| !t.is_element(c) && t.text(c).is_none())
}

// ---------------------------------------------------------------- 链接

/// `:any-link`：带 `href` 的 `<a>` / `<area>`（Blink 也把带 `href` 的 `<link>` 记为链接）。
pub fn is_link<T: Tree>(t: &T, id: T::Id) -> bool {
    matches!(t.local_name(id), Some("a" | "area" | "link")) && t.attr(id, "href").is_some()
}

// ---------------------------------------------------------------- 表单

/// 规范化后的 `<input type>`（未知 / 缺省为 `text`）。
pub fn input_type<T: Tree>(t: &T, id: T::Id) -> String {
    const KNOWN: &[&str] = &[
        "hidden",
        "text",
        "search",
        "tel",
        "url",
        "email",
        "password",
        "date",
        "month",
        "week",
        "time",
        "datetime-local",
        "number",
        "range",
        "color",
        "checkbox",
        "radio",
        "file",
        "submit",
        "image",
        "reset",
        "button",
    ];
    let raw = t
        .attr(id, "type")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if KNOWN.contains(&raw.as_str()) {
        raw
    } else {
        "text".to_owned()
    }
}

/// `<button type>`（缺省 / 非法为 `submit`）。
pub fn button_type<T: Tree>(t: &T, id: T::Id) -> String {
    let raw = t
        .attr(id, "type")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match raw.as_str() {
        "reset" | "button" => raw,
        _ => "submit".to_owned(),
    }
}

/// 能被禁用的元素（HTML §4.10.18.5 加 `optgroup` / `option` / `fieldset`）。
fn can_be_disabled(tag: &str) -> bool {
    matches!(
        tag,
        "button" | "input" | "select" | "textarea" | "optgroup" | "option" | "fieldset"
    )
}

/// HTML「actually disabled」。
pub fn is_disabled<T: Tree>(t: &T, id: T::Id) -> bool {
    let Some(tag) = t.local_name(id) else {
        return false;
    };
    if !t.is_html_element(id) {
        return false;
    }
    match tag {
        "optgroup" => t.attr(id, "disabled").is_some(),
        "option" => {
            t.attr(id, "disabled").is_some()
                || t.parent_element(id).is_some_and(|p| {
                    t.local_name(p) == Some("optgroup") && t.attr(p, "disabled").is_some()
                })
        }
        "button" | "input" | "select" | "textarea" | "fieldset" => {
            t.attr(id, "disabled").is_some() || disabled_by_fieldset(t, id)
        }
        _ => false,
    }
}

/// 在带 `disabled` 的 `<fieldset>` 里、且不在其第一个 `<legend>` 子元素内。
fn disabled_by_fieldset<T: Tree>(t: &T, id: T::Id) -> bool {
    let mut child = id;
    let mut cur = t.parent_element(id);
    while let Some(p) = cur {
        if t.local_name(p) == Some("fieldset") && t.attr(p, "disabled").is_some() {
            let first_legend =
                element_children(t, p).find(|&c| t.local_name(c) == Some("legend"));
            if first_legend != Some(child) {
                return true;
            }
        }
        child = p;
        cur = t.parent_element(p);
    }
    false
}

pub fn is_enabled<T: Tree>(t: &T, id: T::Id) -> bool {
    t.local_name(id).is_some_and(can_be_disabled) && t.is_html_element(id) && !is_disabled(t, id)
}

/// `<option>` 的选中状态：带 `selected` 的选项；单选 `<select>`（`size <= 1` 且非 `multiple`）
/// 若无选项带 `selected`，第一个未禁用选项被选中。
pub fn option_selected<T: Tree>(t: &T, id: T::Id) -> bool {
    if t.local_name(id) != Some("option") {
        return false;
    }
    if t.attr(id, "selected").is_some() {
        return true;
    }
    let Some(select) = owning_select(t, id) else {
        return false;
    };
    let multiple = t.attr(select, "multiple").is_some();
    let size = t
        .attr(select, "size")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if multiple || size > 1 {
        return false;
    }
    let options = select_options(t, select);
    if options.iter().any(|&o| t.attr(o, "selected").is_some()) {
        return false;
    }
    options.iter().find(|&&o| !is_disabled(t, o)) == Some(&id)
}

fn owning_select<T: Tree>(t: &T, option: T::Id) -> Option<T::Id> {
    let p = t.parent_element(option)?;
    match t.local_name(p) {
        Some("select") => Some(p),
        Some("optgroup") => t
            .parent_element(p)
            .filter(|&g| t.local_name(g) == Some("select")),
        _ => None,
    }
}

fn select_options<T: Tree>(t: &T, select: T::Id) -> Vec<T::Id> {
    let mut out = Vec::new();
    for c in element_children(t, select) {
        match t.local_name(c) {
            Some("option") => out.push(c),
            Some("optgroup") => {
                out.extend(element_children(t, c).filter(|&o| t.local_name(o) == Some("option")))
            }
            _ => {}
        }
    }
    out
}

/// `:checked`：勾选的 checkbox / radio、选中的 option。
pub fn is_checked<T: Tree>(t: &T, id: T::Id) -> bool {
    match t.local_name(id) {
        Some("input") => {
            matches!(input_type(t, id).as_str(), "checkbox" | "radio")
                && t.attr(id, "checked").is_some()
                && radio_group_checked_is(t, id)
        }
        Some("option") => option_selected(t, id),
        _ => false,
    }
}

/// 同一 radio 组里只有树序最后一个带 `checked` 的按钮保持选中。
fn radio_group_checked_is<T: Tree>(t: &T, id: T::Id) -> bool {
    if input_type(t, id) != "radio" {
        return true;
    }
    let Some(name) = t.attr(id, "name").filter(|n| !n.is_empty()) else {
        return true;
    };
    let scope = form_owner(t, id).or_else(|| tree_root(t, id));
    let Some(scope) = scope else {
        return true;
    };
    let mut last = None;
    walk_elements(t, scope, &mut |e| {
        if t.local_name(e) == Some("input")
            && input_type(t, e) == "radio"
            && t.attr(e, "name") == Some(name)
            && t.attr(e, "checked").is_some()
        {
            last = Some(e);
        }
    });
    last == Some(id)
}

fn tree_root<T: Tree>(t: &T, id: T::Id) -> Option<T::Id> {
    let mut cur = id;
    while let Some(p) = t.parent(cur) {
        cur = p;
    }
    Some(cur)
}

fn form_owner<T: Tree>(t: &T, id: T::Id) -> Option<T::Id> {
    let mut cur = t.parent_element(id);
    while let Some(p) = cur {
        if t.local_name(p) == Some("form") {
            return Some(p);
        }
        cur = t.parent_element(p);
    }
    None
}

/// 树序遍历后代元素（显式栈）。
fn walk_elements<T: Tree>(t: &T, id: T::Id, f: &mut dyn FnMut(T::Id)) {
    let mut stack: Vec<T::Id> = t.children(id).iter().rev().copied().collect();
    while let Some(n) = stack.pop() {
        if t.is_element(n) {
            f(n);
            stack.extend(t.children(n).iter().rev().copied());
        }
    }
}

/// `:indeterminate`：组内无选中项的 radio、无 `value` 的 `<progress>`。
/// （checkbox 的 `indeterminate` 只能由脚本 IDL 设置，静态文档里为假。）
pub fn is_indeterminate<T: Tree>(t: &T, id: T::Id) -> bool {
    match t.local_name(id) {
        Some("progress") => t.attr(id, "value").is_none(),
        Some("input") if input_type(t, id) == "radio" => {
            let Some(name) = t.attr(id, "name").filter(|n| !n.is_empty()) else {
                return t.attr(id, "checked").is_none();
            };
            let scope = form_owner(t, id).or_else(|| tree_root(t, id));
            let mut any = false;
            if let Some(scope) = scope {
                walk_elements(t, scope, &mut |e| {
                    if t.local_name(e) == Some("input")
                        && input_type(t, e) == "radio"
                        && t.attr(e, "name") == Some(name)
                        && t.attr(e, "checked").is_some()
                    {
                        any = true;
                    }
                });
            }
            !any
        }
        _ => false,
    }
}

/// `:default`：默认勾选的 checkbox / radio、带 `selected` 的 option、表单的默认提交按钮。
pub fn is_default<T: Tree>(t: &T, id: T::Id) -> bool {
    match t.local_name(id) {
        Some("input") => match input_type(t, id).as_str() {
            "checkbox" | "radio" => t.attr(id, "checked").is_some(),
            "submit" | "image" => is_default_button(t, id),
            _ => false,
        },
        Some("button") => button_type(t, id) == "submit" && is_default_button(t, id),
        Some("option") => t.attr(id, "selected").is_some(),
        _ => false,
    }
}

fn is_submit_button<T: Tree>(t: &T, id: T::Id) -> bool {
    match t.local_name(id) {
        Some("button") => button_type(t, id) == "submit",
        Some("input") => matches!(input_type(t, id).as_str(), "submit" | "image"),
        _ => false,
    }
}

fn is_default_button<T: Tree>(t: &T, id: T::Id) -> bool {
    let Some(form) = form_owner(t, id) else {
        return false;
    };
    let mut first = None;
    walk_elements(t, form, &mut |e| {
        if first.is_none() && is_submit_button(t, e) {
            first = Some(e);
        }
    });
    first == Some(id)
}

/// 可变文本的 `<input>` 类型（`readonly` 对它们生效）。
fn input_is_text_mutable(ty: &str) -> bool {
    matches!(
        ty,
        "text"
            | "search"
            | "url"
            | "tel"
            | "email"
            | "password"
            | "date"
            | "month"
            | "week"
            | "time"
            | "datetime-local"
            | "number"
    )
}

/// `:read-write`：可编辑的文本控件或 `contenteditable` 宿主（及其继承可编辑的后代）。
pub fn is_read_write<T: Tree>(t: &T, id: T::Id) -> bool {
    match t.local_name(id) {
        Some("input") => {
            input_is_text_mutable(&input_type(t, id))
                && t.attr(id, "readonly").is_none()
                && !is_disabled(t, id)
        }
        Some("textarea") => t.attr(id, "readonly").is_none() && !is_disabled(t, id),
        Some(_) => is_content_editable(t, id),
        None => false,
    }
}

fn is_content_editable<T: Tree>(t: &T, id: T::Id) -> bool {
    let mut cur = Some(id);
    while let Some(n) = cur {
        if let Some(v) = t.attr(n, "contenteditable") {
            return match v.trim().to_ascii_lowercase().as_str() {
                "" | "true" | "plaintext-only" => true,
                "false" => false,
                _ => {
                    cur = t.parent_element(n);
                    continue;
                }
            };
        }
        cur = t.parent_element(n);
    }
    false
}

/// 表单控件当前值（静态文档：`value` 属性；`<textarea>` 为子文本；`<select>` 为选中项的值）。
fn control_value<T: Tree>(t: &T, id: T::Id) -> String {
    match t.local_name(id) {
        Some("textarea") => text_content(t, id),
        Some("select") => select_options(t, id)
            .into_iter()
            .find(|&o| option_selected(t, o))
            .map(|o| {
                t.attr(o, "value")
                    .map(str::to_owned)
                    .unwrap_or_else(|| text_content(t, o).trim().to_owned())
            })
            .unwrap_or_default(),
        _ => t.attr(id, "value").unwrap_or("").to_owned(),
    }
}

/// `:placeholder-shown`：有非空 `placeholder`（去掉换行后）且值为空的文本控件。
pub fn is_placeholder_shown<T: Tree>(t: &T, id: T::Id) -> bool {
    let supports = match t.local_name(id) {
        Some("textarea") => true,
        Some("input") => matches!(
            input_type(t, id).as_str(),
            "text" | "search" | "url" | "tel" | "email" | "password" | "number"
        ),
        _ => false,
    };
    supports
        && t.attr(id, "placeholder")
            .is_some_and(|p| p.chars().any(|c| c != '\n' && c != '\r'))
        && control_value(t, id).is_empty()
}

fn supports_required<T: Tree>(t: &T, id: T::Id) -> bool {
    match t.local_name(id) {
        Some("select") | Some("textarea") => true,
        Some("input") => !matches!(
            input_type(t, id).as_str(),
            "hidden" | "range" | "color" | "submit" | "image" | "reset" | "button"
        ),
        _ => false,
    }
}

pub fn is_required<T: Tree>(t: &T, id: T::Id) -> bool {
    supports_required(t, id) && t.attr(id, "required").is_some()
}

pub fn is_optional<T: Tree>(t: &T, id: T::Id) -> bool {
    supports_required(t, id) && t.attr(id, "required").is_none()
}

/// 有范围约束的数值型输入的 `(值, min, max)`。
fn numeric_range<T: Tree>(t: &T, id: T::Id) -> Option<(Option<f64>, Option<f64>, Option<f64>)> {
    if t.local_name(id) != Some("input") {
        return None;
    }
    let ty = input_type(t, id);
    let num = |s: Option<&str>| s.and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
    match ty.as_str() {
        "number" => Some((num(t.attr(id, "value")), num(t.attr(id, "min")), num(t.attr(id, "max")))),
        // range 有默认范围 [0, 100]，值被钳制在范围内，因此永不越界。
        "range" => Some((None, Some(0.0), Some(100.0))),
        _ => None,
    }
}

/// `:in-range` / `:out-of-range` 只适用于有范围限制的控件。
pub fn range_state<T: Tree>(t: &T, id: T::Id) -> Option<bool> {
    let (value, min, max) = numeric_range(t, id)?;
    if min.is_none() && max.is_none() {
        return None;
    }
    if is_disabled(t, id) || t.attr(id, "readonly").is_some() {
        // 不受约束校验的控件既不 in-range 也不 out-of-range（Blink `IsInRange` 要求 willValidate）。
        return None;
    }
    let Some(v) = value else {
        return Some(true);
    };
    Some(min.is_none_or(|m| v >= m) && max.is_none_or(|m| v <= m))
}

/// 控件是否参与约束校验（未禁用、非只读、非 hidden / button / reset）。
fn will_validate<T: Tree>(t: &T, id: T::Id) -> bool {
    if is_disabled(t, id) {
        return false;
    }
    match t.local_name(id) {
        Some("input") => {
            !matches!(input_type(t, id).as_str(), "hidden" | "button" | "reset")
                && t.attr(id, "readonly").is_none()
        }
        Some("textarea") => t.attr(id, "readonly").is_none(),
        Some("select") => true,
        Some("button") => button_type(t, id) == "submit",
        _ => false,
    }
}

/// 约束校验：`Some(true)` 有效、`Some(false)` 无效、`None` 不适用（`:valid` / `:invalid` 都不匹配）。
/// 静态文档只检查 `required` 缺值与数值越界；`<form>` / `<fieldset>` 汇总其后代。
pub fn validity<T: Tree>(t: &T, id: T::Id) -> Option<bool> {
    match t.local_name(id) {
        Some("form") | Some("fieldset") => {
            let mut ok = true;
            walk_elements(t, id, &mut |e| {
                if validity_of_control(t, e) == Some(false) {
                    ok = false;
                }
            });
            Some(ok)
        }
        _ => validity_of_control(t, id),
    }
}

fn validity_of_control<T: Tree>(t: &T, id: T::Id) -> Option<bool> {
    if !will_validate(t, id) {
        return None;
    }
    if is_required(t, id) {
        let missing = match t.local_name(id) {
            Some("input") if matches!(input_type(t, id).as_str(), "checkbox") => {
                t.attr(id, "checked").is_none()
            }
            Some("input") if input_type(t, id) == "radio" => is_indeterminate(t, id),
            _ => control_value(t, id).is_empty(),
        };
        if missing {
            return Some(false);
        }
    }
    if range_state(t, id) == Some(false) {
        return Some(false);
    }
    Some(true)
}

/// `:defined`：内置元素恒为真；自主自定义元素（名字含 `-`）没有注册表可查，为假。
pub fn is_defined<T: Tree>(t: &T, id: T::Id) -> bool {
    t.local_name(id)
        .is_some_and(|n| !(t.is_html_element(id) && n.contains('-')))
}

/// `:open`：带 `open` 属性的 `<details>` / `<dialog>`。
pub fn is_open<T: Tree>(t: &T, id: T::Id) -> bool {
    matches!(t.local_name(id), Some("details" | "dialog")) && t.attr(id, "open").is_some()
}

// ---------------------------------------------------------------- Sizzle

/// Sizzle 的表单类伪类（`:input` / `:button` / `:text` / ...）与 `:header`。
pub fn sizzle_form_pseudo<T: Tree>(t: &T, id: T::Id, p: &PseudoClass) -> Option<bool> {
    let tag = t.local_name(id)?.to_ascii_lowercase();
    Some(match p {
        PseudoClass::Header => matches!(tag.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6"),
        PseudoClass::Input => matches!(tag.as_str(), "input" | "select" | "textarea" | "button"),
        PseudoClass::Button => {
            tag == "button" || (tag == "input" && input_type(t, id) == "button")
        }
        PseudoClass::InputType(want) => {
            tag == "input"
                && input_type(t, id) == *want
                && (*want != "text"
                    || t.attr(id, "type")
                        .is_none_or(|a| a.eq_ignore_ascii_case("text")))
        }
        PseudoClass::ButtonType(want) => match tag.as_str() {
            "input" => input_type(t, id) == *want,
            "button" => button_type(t, id) == *want,
            _ => false,
        },
        PseudoClass::Parent => !sizzle_is_empty(t, id),
        PseudoClass::Selected => option_selected(t, id),
        PseudoClass::Animated => false,
        _ => return None,
    })
}

// ---------------------------------------------------------------- 汇总

/// 不依赖调用方环境的伪类判定。返回 `None` 表示该伪类需要调用方处理
/// （`:root`、结构 / 逻辑组合 / `:scope` / `:focus` / `:target` / Sizzle 的可见性与集合位置等）。
pub fn element_state<T: Tree>(t: &T, id: T::Id, p: &PseudoClass) -> Option<bool> {
    use PseudoClass as P;
    Some(match p {
        P::Empty => is_empty(t, id),
        P::AnyLink | P::Link => is_link(t, id),
        P::Visited => false,
        P::Hover | P::Active | P::FocusWithin | P::Never => false,
        P::Enabled => is_enabled(t, id),
        P::Disabled => is_disabled(t, id),
        P::Checked => is_checked(t, id),
        P::Indeterminate => is_indeterminate(t, id),
        P::Default => is_default(t, id),
        P::ReadWrite => is_read_write(t, id),
        P::ReadOnly => !is_read_write(t, id),
        P::PlaceholderShown => is_placeholder_shown(t, id),
        P::Required => is_required(t, id),
        P::Optional => is_optional(t, id),
        P::Valid => validity(t, id) == Some(true),
        P::Invalid => validity(t, id) == Some(false),
        P::InRange => range_state(t, id) == Some(true),
        P::OutOfRange => range_state(t, id) == Some(false),
        P::Defined => is_defined(t, id),
        P::Open => is_open(t, id),
        P::Dir(want) => *want != Dir::Other && directionality(t, id) == *want,
        P::Lang(ranges) => match lang_of(t, id) {
            Some(tag) => ranges.iter().any(|r| lang_matches(&tag, r)),
            None => false,
        },
        P::Header
        | P::Input
        | P::Button
        | P::InputType(_)
        | P::ButtonType(_)
        | P::Parent
        | P::Selected
        | P::Animated => return sizzle_form_pseudo(t, id, p),
        P::Contains(text) => text_content(t, id).contains(text.as_str()),
        _ => return None,
    })
}

/// 结构伪类（`:first-child` 等与 `:nth-*()`）。`of_filter` 由调用方提供（`of S` 的匹配）。
pub fn structural<T: Tree>(
    t: &T,
    id: T::Id,
    p: &PseudoClass,
    of_filter: &dyn Fn(T::Id) -> bool,
) -> Option<bool> {
    use PseudoClass as P;
    let all = |_: T::Id| true;
    let pos = |kind: NthKind| nth_position(t, id, kind, &all);
    Some(match p {
        P::FirstChild => pos(NthKind::Child) == Some(1),
        P::LastChild => pos(NthKind::LastChild) == Some(1),
        P::OnlyChild => pos(NthKind::Child) == Some(1) && pos(NthKind::LastChild) == Some(1),
        P::FirstOfType => pos(NthKind::OfType) == Some(1),
        P::LastOfType => pos(NthKind::LastOfType) == Some(1),
        P::OnlyOfType => pos(NthKind::OfType) == Some(1) && pos(NthKind::LastOfType) == Some(1),
        P::Nth { kind, nth, of } => {
            let idx = if of.is_some() {
                nth_position(t, id, *kind, of_filter)
            } else {
                pos(*kind)
            };
            idx.is_some_and(|i| nth.matches(i))
        }
        _ => return None,
    })
}

/// 复合选择器里与环境无关的部分（类型、id、class、属性）是否匹配。伪类由调用方逐个判定。
pub fn compound_basics_match<T: Tree>(
    t: &T,
    id: T::Id,
    c: &Compound,
    quirks_mode: bool,
) -> bool {
    let Some(local) = t.local_name(id) else {
        return false;
    };
    // 命名空间判定要沿祖先走，只在大小写会影响结果时才求（惰性缓存）。
    let mut html_cache: Option<bool> = None;
    let mut html = || *html_cache.get_or_insert_with(|| t.is_html_element(id));
    if let (Some(lower), Some(raw)) = (&c.tag, &c.raw_tag) {
        let ok = if lower == raw {
            // 书写全小写：外来元素的本地名若含大写（`foreignObject`）只能按原样比。
            local == lower
        } else {
            c.tag_matches(local, html())
        };
        if !ok {
            return false;
        }
    } else if c.no_namespace {
        return false;
    }
    if !c.ids.is_empty() {
        let Some(actual) = t.attr(id, "id") else {
            return false;
        };
        let ok = c.ids.iter().all(|want| {
            if quirks_mode {
                actual.eq_ignore_ascii_case(want)
            } else {
                actual == want
            }
        });
        if !ok {
            return false;
        }
    }
    if !c.classes.is_empty() {
        let Some(actual) = t.attr(id, "class") else {
            return false;
        };
        let ok = c.classes.iter().all(|want| {
            actual
                .split(|ch: char| matches!(ch, ' ' | '\t' | '\n' | '\x0C' | '\r'))
                .any(|tok| {
                    if quirks_mode {
                        tok.eq_ignore_ascii_case(want)
                    } else {
                        tok == want
                    }
                })
        });
        if !ok {
            return false;
        }
    }
    c.attrs.iter().all(|a| {
        let needs_ns = a.name != a.raw_name
            || (a.case == crate::ast::AttrCase::Default && legacy_case_insensitive_attr(&a.name));
        let h = if needs_ns { html() } else { true };
        a.matches(t.attr(id, a.lookup_name(h)), h)
    })
}

#[cfg(test)]
mod tests {
    use super::lang_matches;

    #[test]
    fn extended_language_filtering() {
        assert!(lang_matches("de-ch", "de"));
        assert!(lang_matches("de-latn-ch", "de-ch"));
        assert!(lang_matches("de-ch-1996", "*-ch"));
        assert!(!lang_matches("de", "de-ch"));
        assert!(!lang_matches("de-x-ch", "de-ch"));
        assert!(lang_matches("en", "*"));
        assert!(!lang_matches("", "en"));
    }
}
