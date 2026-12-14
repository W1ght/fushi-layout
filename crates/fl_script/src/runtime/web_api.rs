//! 原生桥的 Web API 扩展：与排版引擎联动的几何 / 计算样式（同步布局）与 `DOMParser`。
//!
//! 作为 `runtime` 的子模块，复用其私有的句柄解析与宿主状态访问（`with_node` / `with_inner`），
//! 但状态（布局缓存）由这里的闭包自己持有，不往 `HostInner` 里加字段。
//! 垫片侧见 `web_shim.js`：每个会改树的原生调用前后推进「布局代」，几何查询把当前代传进来，
//! 代没变就读缓存，变了就同步重排（见 [`crate::layout_bridge`]）。

use std::cell::RefCell;
use std::rc::Rc;

use rquickjs::function::Rest;
use rquickjs::{Ctx, Function, Object, Value};

use super::{
    arg_node, arg_num, arg_str, create_with, js_string, json_value, with_inner, with_node,
    JsResult, Shared,
};
use crate::dom::{NodeId, ScriptDom};
use crate::layout_bridge::{
    approximate_geometry, computed_style_from_snapshot, geometry_from_snapshot, LayoutCache,
    LayoutSnapshot,
};

type WebFn = for<'js> fn(&Ctx<'js>, &Shared, &RefCell<LayoutCache>, &[Value<'js>]) -> JsResult<Value<'js>>;

/// 往原生桥上追加 Web API 扩展函数。同名函数覆盖 `build_native_bridge` 里的旧实现
/// （`getComputedStyleJson` / `getRectJson` 由这里的布局联动版本取代）。
pub(super) fn extend_bridge<'js>(
    ctx: &Ctx<'js>,
    shared: &Rc<Shared>,
    bridge: &Object<'js>,
) -> JsResult<()> {
    let cache = Rc::new(RefCell::new(LayoutCache::default()));
    let functions: &[(&str, WebFn)] = &[
        ("layoutGeometryJson", native_layout_geometry_json),
        ("getComputedStyleJson", native_computed_style_json),
        ("getRectJson", native_rect_json),
        ("viewportJson", native_viewport_json),
        ("parseHtmlDocument", native_parse_html_document),
    ];
    for &(name, f) in functions {
        let sh = Rc::clone(shared);
        let cache = Rc::clone(&cache);
        let func = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            f(&ctx, &sh, &cache, &args.0)
        })?
        .with_name(name)?;
        bridge.set(name, func)?;
    }
    Ok(())
}

/// 读布局代参数（垫片传入的非负整数；缺省或非法时按 0，即「从未变过」）。
fn arg_epoch<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<u64> {
    let n = arg_num(ctx, args, idx)?;
    Ok(if n.is_finite() && n >= 0.0 && n <= super::MAX_SAFE_INTEGER {
        n as u64
    } else {
        0
    })
}

/// 在宿主状态上取 `epoch` 代的布局快照并计算结果。没有提供者时 `f` 收到 `None`。
/// 布局失败时记一条脚本错误（每次失败只记一次），退回近似几何。
fn with_layout<R>(
    inner: &mut super::HostInner,
    cache: &RefCell<LayoutCache>,
    epoch: u64,
    f: impl FnOnce(Option<&LayoutSnapshot>, &ScriptDom) -> R,
) -> R {
    let provider = inner.config.layout_provider.clone();
    let Some(provider) = provider else {
        return f(None, &inner.dom);
    };
    let mut cache = cache.borrow_mut();
    let had_error = cache.last_error.is_some();
    cache.refresh(epoch, provider.as_ref(), &inner.dom);
    if !had_error {
        if let Some(err) = cache.last_error.clone() {
            inner.push_error(format!("同步布局失败，几何退回近似值：{err}"));
        }
    }
    f(cache.current(), &inner.dom)
}

/// `layoutGeometryJson(handle, epoch)`：元素的完整几何（border box、片段、边框、滚动尺寸、
/// 视口、`position` / `display`），供 `getBoundingClientRect` / `offset*` / `client*` / `scroll*`。
fn native_layout_geometry_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let epoch = arg_epoch(ctx, args, 1)?;
    let reply = with_node(ctx, sh, h, |inner, id| {
        with_layout(inner, cache, epoch, |snapshot, dom| match snapshot {
            Some(s) => geometry_from_snapshot(s, dom, id),
            None => approximate_geometry(dom, id),
        })
    })?;
    json_value(ctx, &reply, "{}")
}

/// `getComputedStyleJson(handle, epoch)`：简化级联打底、引擎已解析值覆盖。
fn native_computed_style_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let epoch = arg_epoch(ctx, args, 1)?;
    let map = with_node(ctx, sh, h, |inner, id| {
        with_layout(inner, cache, epoch, |snapshot, dom| {
            computed_style_from_snapshot(snapshot, dom, id)
        })
    })?;
    json_value(ctx, &map, "{}")
}

/// 兼容旧调用方的 `getRectJson(handle, epoch)`：只回 border box（DOMRect 形状）。
fn native_rect_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let epoch = arg_epoch(ctx, args, 1)?;
    let r = with_node(ctx, sh, h, |inner, id: NodeId| {
        with_layout(inner, cache, epoch, |snapshot, dom| match snapshot {
            Some(s) => geometry_from_snapshot(s, dom, id).rect,
            None => approximate_geometry(dom, id).rect,
        })
    })?;
    let json = serde_json::json!({
        "x": r.x, "y": r.y, "top": r.y, "left": r.x,
        "width": r.width, "height": r.height,
        "right": r.x + r.width, "bottom": r.y + r.height,
    })
    .to_string();
    js_string(ctx, &json)
}

/// `viewportJson(epoch)`：视口宽高（`innerWidth` / `innerHeight`、根元素 `clientWidth`）。
/// 视口来自布局提供者；没有提供者时为旧的固定值 360×640。
fn native_viewport_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let epoch = arg_epoch(ctx, args, 0)?;
    let viewport = with_inner(ctx, sh, |inner| {
        with_layout(inner, cache, epoch, |snapshot, _| {
            snapshot.map_or([360.0, 640.0], |s| s.viewport)
        })
    })?;
    json_value(ctx, &viewport, "[360,640]")
}

/// `parseHtmlDocument(html)`：`DOMParser.parseFromString(html, 'text/html')`。
///
/// 新建一个不连入主文档的子文档，以 `<html>` 为上下文按 HTML 片段算法解析（插入模式从
/// 「before head」开始，`<head>` / `<body>` 照常补全），因此脚本元素永不执行（规范要求
/// DOMParser 产出的文档禁用脚本），节点 / 深度 / 字节配额照常计入。
fn native_parse_html_document<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _cache: &RefCell<LayoutCache>,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let html = arg_str(ctx, args, 0)?;
    create_with(ctx, sh, |dom| {
        let doc = dom.alloc(crate::dom::NodeKind::Document)?;
        let root = dom.create_element("html")?;
        dom.append_child(doc, root)?;
        dom.set_inner_html(root, &html)?;
        // 片段算法在空输入时不补 head / body；与 DOMParser 一致补上空的。
        if dom.special_node(doc, "head").is_none() {
            let head = dom.create_element("head")?;
            let first = dom.node(root).and_then(|n| n.children.first().copied());
            match first {
                Some(f) => {
                    dom.insert_before(root, head, Some(f))?;
                }
                None => {
                    dom.append_child(root, head)?;
                }
            }
        }
        if dom.special_node(doc, "body").is_none() {
            let body = dom.create_element("body")?;
            dom.append_child(root, body)?;
        }
        Ok(doc)
    })
}
