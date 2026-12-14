//! Issue #18 引擎选型实测：同一份 DOM 子集垫片（`crates/fl_script/src/dom_shim.js`）、同一个 Rust DOM
//! （`fl_script::dom::ScriptDom`）、同一段 jQuery 3.7.1 与同一组操作，分别跑在
//! - QuickJS（rquickjs 0.11 / QuickJS-ng）：直接用 `fl_script::ScriptSession`（已选定的生产实现，
//!   含工作线程、中断回调、内存 / 栈上限等全部沙箱开销）；
//! - Boa 0.20：本文件内实现同名原生桥（线程局部状态 + 函数指针，不含沙箱预算），垫片与操作完全相同。
//!
//! 内存用计数型全局分配器统计（`fl_script` 让 QuickJS 经 `RustAllocator` 走 Rust 分配器，两边口径一致）。
//!
//! **一次性选型基准**（issue #70）：引擎已裁定为 QuickJS，这里只为复现 `docs/script-engine.md` §2
//! 的数字而保留，不随 fl_script 演进补测新功能，计时结果也不作为任何门槛。CI 的
//! `script-engine-bench` job 只保证它仍能编译（fmt / clippy）并跑通一次两引擎的 jQuery 冒烟，
//! 防止 fl_script 改桥 / 垫片后漂移到无法复现；Boa 与 `peak_alloc` 依赖只用于这里，
//! 锁文件不随主工作区升级。
//!
//! 用法：
//! - `cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- <jquery.js> [轮数]`
//! - `cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- --probe`

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use boa_engine::object::ObjectInitializer;
use boa_engine::{
    js_string, Context, JsArgs, JsNativeError, JsObject, JsResult, JsValue, NativeFunction, Source,
};
use fl_script::dom::{DomError, NodeId, ScriptDom};
use fl_script::{ScriptConfig, ScriptSession};
use peak_alloc::PeakAlloc;
use serde::Serialize;

// 计数型全局分配器（peak_alloc 提供，本文件不写 unsafe）。
#[global_allocator]
static GLOBAL: PeakAlloc = PeakAlloc;

fn current_bytes() -> usize {
    GLOBAL.current_usage()
}

fn peak_bytes() -> usize {
    GLOBAL.peak_usage()
}

fn reset_peak() -> usize {
    GLOBAL.reset_peak_usage();
    GLOBAL.current_usage()
}

// 与 fl_script 运行时一致：垫片文件是函数声明，包成函数表达式求值才得到初始化函数，且不写入全局作用域。
const DOM_SHIM_JS: &str = concat!(
    "(",
    include_str!("../../../crates/fl_script/src/dom_shim.js"),
    "\n)"
);
const VIRTUAL_EPOCH_MS: u64 = 1_700_000_000_000;

const HTML: &str = r#"<!DOCTYPE html>
<html lang="en"><head><style>
.panel { display: none; }
.active { color: #1d4e89; }
</style></head><body>
<div class="dict-entry">
  <button id="btn">Toggle</button>
  <div id="panel" class="panel"><p>Definition body</p></div>
</div>
</body></html>"#;

const READY_JS: &str = r#"
$(document).ready(function () {
  $('#btn').addClass('ready').attr('data-wired', '1').css('padding-left', '6px');
  $('#btn').on('click', function () {
    $('#panel').toggle();
    $(this).toggleClass('active');
  });
});
"#;

#[derive(Default, Clone, Copy)]
struct Sample {
    cold_engine: Duration,
    init: Duration,
    load_jq: Duration,
    ready: Duration,
    click: Duration,
    peak_bytes: usize,
    retained_bytes: usize,
}

fn panel_display(dom: &ScriptDom) -> String {
    let panel = dom
        .get_element_by_id(dom.document, "panel")
        .expect("#panel");
    dom.computed_style_map(panel)
        .get("display")
        .cloned()
        .unwrap_or_default()
}

fn bench_config() -> ScriptConfig {
    ScriptConfig {
        call_time_limit: Duration::from_secs(30),
        ..ScriptConfig::default()
    }
}

fn bench_qjs(jq: &str) -> Sample {
    let mut s = Sample::default();
    let t = Instant::now();
    let bare_rt = rquickjs::Runtime::new().expect("qjs rt");
    let bare_ctx = rquickjs::Context::full(&bare_rt).expect("qjs ctx");
    s.cold_engine = t.elapsed();
    drop(bare_ctx);
    drop(bare_rt);

    let base = reset_peak();
    let t = Instant::now();
    let mut sess = ScriptSession::new(HTML, bench_config()).expect("QuickJS 会话");
    s.init = t.elapsed();

    let t = Instant::now();
    sess.eval_script(jq).expect("QuickJS 加载 jQuery");
    s.load_jq = t.elapsed();

    let t = Instant::now();
    sess.eval_script(READY_JS).expect("QuickJS ready");
    let report = sess.run_document_scripts().expect("QuickJS 生命周期");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    s.ready = t.elapsed();

    let t = Instant::now();
    assert!(sess.click("#btn").expect("QuickJS 点击"));
    s.click = t.elapsed();

    let display = sess.with_dom(panel_display).expect("QuickJS DOM");
    assert_eq!(display, "block", "QuickJS: jQuery .toggle() 未生效");
    s.peak_bytes = peak_bytes().saturating_sub(base);
    s.retained_bytes = current_bytes().saturating_sub(base);
    drop(sess);
    s
}

// ---------------- Boa：最小原生桥（对照用，不含沙箱预算） ----------------

/// Boa 侧共享状态：同一个 Rust DOM + 虚拟时钟定时器。
struct BoaState {
    dom: ScriptDom,
    now_ms: u64,
    next_timer: u64,
    timers: BTreeMap<u64, (u64, u64, bool)>,
}

thread_local! {
    static BOA_STATE: RefCell<Option<Rc<RefCell<BoaState>>>> = const { RefCell::new(None) };
}

fn st() -> Rc<RefCell<BoaState>> {
    BOA_STATE
        .with(|s| s.borrow().clone())
        .expect("Boa 状态未初始化")
}

fn s_val(s: &str) -> JsValue {
    JsValue::from(js_string!(s))
}

fn json_val<T: Serialize>(v: &T) -> JsValue {
    s_val(&serde_json::to_string(v).unwrap_or_default())
}

fn dom_err(e: &DomError) -> JsValue {
    s_val(&format!("{}:{e}", e.dom_exception_name()))
}

fn id_val(id: NodeId) -> JsValue {
    JsValue::from(i32::try_from(id).unwrap_or(i32::MAX))
}

fn opt_id(id: Option<NodeId>) -> JsValue {
    JsValue::from(id.map_or(-1, |v| i32::try_from(v).unwrap_or(i32::MAX)))
}

fn id_or_err(r: Result<NodeId, DomError>) -> JsValue {
    r.map_or_else(|e| dom_err(&e), id_val)
}

fn unit_or_err<T>(r: Result<T, DomError>) -> JsValue {
    r.map_or_else(|e| dom_err(&e), |_| JsValue::undefined())
}

fn a_num(a: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<f64> {
    a.get_or_undefined(i).to_number(ctx)
}

fn a_str(a: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(a.get_or_undefined(i)
        .to_string(ctx)?
        .to_std_string_escaped())
}

/// 节点 ID：越界或非法时报 TypeError（与 fl_script 一致）。
fn a_node(a: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<NodeId> {
    let n = a_num(a, i, ctx)?;
    let id = if n.is_finite() && n >= 0.0 && n.fract() == 0.0 {
        n as NodeId
    } else {
        usize::MAX
    };
    st().borrow()
        .dom
        .check_id(id)
        .map_err(|_| JsNativeError::typ().with_message("无效节点").into())
}

fn syntax_err(e: String) -> boa_engine::JsError {
    JsNativeError::syntax().with_message(e).into()
}

type BoaFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

fn boa_bridge(ctx: &mut Context) -> JsObject {
    let functions: &[(&str, BoaFn)] = &[
        ("getNodeInfoJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let s = st();
            let s = s.borrow();
            Ok(s_val(
                &serde_json::json!({
                    "nodeType": s.dom.nodes[id].kind.node_type(),
                    "tag": s.dom.tag_name(id).unwrap_or(""),
                })
                .to_string(),
            ))
        }),
        ("getSpecialNode", |_, a, c| {
            let d = a_node(a, 0, c)?;
            let name = a_str(a, 1, c)?;
            Ok(opt_id(st().borrow().dom.special_node(d, &name)))
        }),
        ("createSubDocument", |_, _, _| {
            Ok(id_or_err(st().borrow_mut().dom.create_sub_document()))
        }),
        ("createElem", |_, a, c| {
            let t = a_str(a, 0, c)?;
            Ok(id_or_err(st().borrow_mut().dom.create_element(&t)))
        }),
        ("createText", |_, a, c| {
            let t = a_str(a, 0, c)?;
            Ok(id_or_err(st().borrow_mut().dom.create_text(&t)))
        }),
        ("createComment", |_, a, c| {
            let t = a_str(a, 0, c)?;
            Ok(id_or_err(st().borrow_mut().dom.create_comment(&t)))
        }),
        ("createFragment", |_, _, _| {
            Ok(id_or_err(st().borrow_mut().dom.create_fragment()))
        }),
        ("getAttr", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let name = a_str(a, 1, c)?;
            Ok(st()
                .borrow()
                .dom
                .attr(id, &name)
                .map_or_else(JsValue::null, s_val))
        }),
        ("setAttr", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let (n, v) = (a_str(a, 1, c)?, a_str(a, 2, c)?);
            Ok(unit_or_err(st().borrow_mut().dom.set_attr(id, &n, &v)))
        }),
        ("removeAttr", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let n = a_str(a, 1, c)?;
            st().borrow_mut().dom.remove_attr(id, &n);
            Ok(JsValue::undefined())
        }),
        ("hasAttr", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let n = a_str(a, 1, c)?;
            Ok(JsValue::from(st().borrow().dom.has_attr(id, &n)))
        }),
        ("getAttrsJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(json_val(&st().borrow().dom.attrs_pairs(id)))
        }),
        ("getText", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(s_val(&st().borrow().dom.text_content(id)))
        }),
        ("setText", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let v = a_str(a, 1, c)?;
            Ok(unit_or_err(st().borrow_mut().dom.set_text_content(id, &v)))
        }),
        ("getInnerHtml", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(s_val(&st().borrow().dom.inner_html(id)))
        }),
        ("setInnerHtml", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let v = a_str(a, 1, c)?;
            Ok(unit_or_err(st().borrow_mut().dom.set_inner_html(id, &v)))
        }),
        ("getOuterHtml", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(s_val(&st().borrow().dom.outer_html(id)))
        }),
        ("getParent", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(opt_id(st().borrow().dom.nodes[id].parent))
        }),
        ("getSibling", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let delta = a.get_or_undefined(1).to_i32(c)?;
            let elems = a.get_or_undefined(2).to_boolean();
            Ok(opt_id(st().borrow().dom.sibling(id, delta, elems)))
        }),
        ("getChildNodesJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(json_val(&st().borrow().dom.nodes[id].children))
        }),
        ("getChildrenJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(json_val(&st().borrow().dom.element_children(id)))
        }),
        ("appendChild", |_, a, c| {
            let (p, ch) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            Ok(unit_or_err(st().borrow_mut().dom.append_child(p, ch)))
        }),
        ("insertBefore", |_, a, c| {
            let (p, ch) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            let r = if a_num(a, 2, c)? < 0.0 {
                None
            } else {
                Some(a_node(a, 2, c)?)
            };
            Ok(unit_or_err(st().borrow_mut().dom.insert_before(p, ch, r)))
        }),
        ("removeChild", |_, a, c| {
            let (p, ch) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            Ok(unit_or_err(st().borrow_mut().dom.remove_child(p, ch)))
        }),
        ("replaceChild", |_, a, c| {
            let (p, n, o) = (a_node(a, 0, c)?, a_node(a, 1, c)?, a_node(a, 2, c)?);
            Ok(unit_or_err(st().borrow_mut().dom.replace_child(p, n, o)))
        }),
        ("cloneNode", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let deep = a.get_or_undefined(1).to_boolean();
            Ok(id_or_err(st().borrow_mut().dom.clone_node(id, deep)))
        }),
        ("contains", |_, a, c| {
            let (x, y) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            Ok(JsValue::from(st().borrow().dom.contains(x, y)))
        }),
        ("isConnected", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(JsValue::from(st().borrow().dom.is_connected(id)))
        }),
        ("comparePos", |_, a, c| {
            let (x, y) = (a_node(a, 0, c)?, a_node(a, 1, c)?);
            Ok(JsValue::from(i32::from(
                st().borrow().dom.compare_document_position(x, y),
            )))
        }),
        ("getById", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let t = a_str(a, 1, c)?;
            Ok(opt_id(st().borrow().dom.get_element_by_id(r, &t)))
        }),
        ("getByTagJson", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let t = a_str(a, 1, c)?;
            Ok(json_val(&st().borrow().dom.get_elements_by_tag_name(r, &t)))
        }),
        ("getByClassJson", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let t = a_str(a, 1, c)?;
            Ok(json_val(
                &st().borrow().dom.get_elements_by_class_name(r, &t),
            ))
        }),
        ("queryOne", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let sel = a_str(a, 1, c)?;
            let found = st().borrow().dom.query_selector(r, &sel);
            found.map(opt_id).map_err(syntax_err)
        }),
        ("queryAllJson", |_, a, c| {
            let r = a_node(a, 0, c)?;
            let sel = a_str(a, 1, c)?;
            let found = st().borrow().dom.query_selector_all(r, &sel);
            found.map(|ids| json_val(&ids)).map_err(syntax_err)
        }),
        ("matches", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let sel = a_str(a, 1, c)?;
            let s = st();
            let m = fl_script::selector::matches_selector_list(&s.borrow().dom, id, &sel);
            m.map(JsValue::from).map_err(syntax_err)
        }),
        ("getComputedStyleJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            Ok(json_val(&st().borrow().dom.computed_style_map(id)))
        }),
        ("getRectJson", |_, a, c| {
            let id = a_node(a, 0, c)?;
            let s = st();
            let s = s.borrow();
            let dom = &s.dom;
            let mut visible = dom.is_connected(id);
            let mut cur = Some(id);
            while visible {
                let Some(n) = cur else { break };
                if dom.tag_name(n).is_some()
                    && dom.computed_style_map(n).get("display").map(String::as_str) == Some("none")
                {
                    visible = false;
                }
                cur = dom.nodes[n].parent;
            }
            let (w, h) = if visible { (100, 20) } else { (0, 0) };
            Ok(s_val(&format!(
                "{{\"x\":0,\"y\":0,\"top\":0,\"left\":0,\"width\":{w},\"height\":{h},\"right\":{w},\"bottom\":{h}}}"
            )))
        }),
        ("activateAnchor", |_, _, _| Ok(JsValue::undefined())),
        ("navigate", |_, _, _| Ok(JsValue::undefined())),
        ("reportError", |_, a, c| {
            eprintln!("[boa] 脚本错误：{}", a_str(a, 0, c)?);
            Ok(JsValue::undefined())
        }),
        ("scheduleTimer", |_, a, c| {
            let delay = a_num(a, 0, c)?.max(0.0) as u64;
            let repeat = a.get_or_undefined(1).to_boolean();
            let s = st();
            let mut s = s.borrow_mut();
            let id = s.next_timer;
            s.next_timer += 1;
            let at = s.now_ms + delay;
            s.timers.insert(id, (at, delay.max(16), repeat));
            Ok(JsValue::from(id as f64))
        }),
        ("cancelTimer", |_, a, c| {
            let id = a_num(a, 0, c)? as u64;
            st().borrow_mut().timers.remove(&id);
            Ok(JsValue::undefined())
        }),
        ("now", |_, _, _| {
            Ok(JsValue::from(st().borrow().now_ms as f64))
        }),
        // 与 fl_script `native_array_length` 同语义：真数组（Array 异质对象，不含 Proxy）返回
        // `length`，其他值返回 -1。垫片据此决定数组方法走引擎内建还是可中断的 JS 实现。
        // fl_script 侧还兼作墙钟检查点；本基准的 Boa 侧不含沙箱预算，只保留判定语义。
        ("arrayLength", |_, a, c| {
            let len = match a.get_or_undefined(0).as_object() {
                // Boa 的 `is_array` 只认 Array 异质对象（Proxy 的 vtable 不同），
                // 与 QuickJS 侧「`is_array` 且不是 Proxy」一致；真数组的 `length` 是自有数据属性，读取不执行脚本。
                Some(obj) if obj.is_array() => obj.get(js_string!("length"), c)?.to_number(c)?,
                _ => -1.0,
            };
            Ok(JsValue::from(len))
        }),
        // fl_script 侧是墙钟超时 / 宿主取消检查点；本基准的 Boa 侧没有墙钟预算，空操作。
        ("checkpoint", |_, _, _| Ok(JsValue::undefined())),
    ];
    // 垫片对原生桥的调用是惰性的，缺函数只会在某个被包装的内建第一次被调用时报
    // 「not a callable function」。这里在建桥时对照垫片源码里出现的每个 `native.<名字>`，
    // 缺了就直接列出名字（fl_script 新增桥函数后本基准需同步补齐）。
    let missing: Vec<&str> = shim_native_names()
        .into_iter()
        .filter(|n| !functions.iter().any(|(name, _)| name == n))
        .collect();
    assert!(
        missing.is_empty(),
        "Boa 原生桥缺少垫片用到的函数：{missing:?}"
    );
    let mut init = ObjectInitializer::new(ctx);
    for &(name, f) in functions {
        init.function(NativeFunction::from_fn_ptr(f), js_string!(name), 0);
    }
    init.build()
}

/// 垫片源码中以 `native.<标识符>` 形式引用的原生桥函数名（去重）。
fn shim_native_names() -> Vec<&'static str> {
    let mut names = Vec::new();
    for (pos, _) in DOM_SHIM_JS.match_indices("native.") {
        // 前一个字符是标识符字符时不是 `native` 这个变量（如 `isNative.`）。
        let prev = DOM_SHIM_JS[..pos].chars().next_back();
        if prev.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$') {
            continue;
        }
        let rest = &DOM_SHIM_JS[pos + "native.".len()..];
        let end = rest
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .unwrap_or(rest.len());
        let name = &rest[..end];
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn boa_call(entry: &JsObject, name: &str, args: &[JsValue], ctx: &mut Context) {
    let f = entry
        .get(js_string!(name), ctx)
        .expect("入口")
        .as_callable()
        .cloned()
        .expect("入口函数");
    f.call(&JsValue::undefined(), args, ctx).expect(name);
    ctx.run_jobs();
}

fn boa_settle(entry: &JsObject, ctx: &mut Context) {
    for _ in 0..256 {
        let next = {
            let s = st();
            let mut s = s.borrow_mut();
            let Some((&id, &(at, interval, repeat))) =
                s.timers.iter().min_by_key(|(id, t)| (t.0, **id))
            else {
                break;
            };
            s.now_ms = s.now_ms.max(at);
            let now = s.now_ms;
            if repeat {
                s.timers.insert(id, (now + interval, interval, true));
            } else {
                s.timers.remove(&id);
            }
            (id, now)
        };
        boa_call(
            entry,
            "invokeTimer",
            &[JsValue::from(next.0 as f64), JsValue::from(next.1 as f64)],
            ctx,
        );
    }
}

fn bench_boa(jq: &str) -> Sample {
    let mut s = Sample::default();
    let t = Instant::now();
    let bare = Context::default();
    s.cold_engine = t.elapsed();
    drop(bare);

    let base = reset_peak();
    let t = Instant::now();
    let mut ctx = Context::default();
    let state = Rc::new(RefCell::new(BoaState {
        dom: ScriptDom::parse_document(HTML),
        now_ms: VIRTUAL_EPOCH_MS,
        next_timer: 1,
        timers: BTreeMap::new(),
    }));
    BOA_STATE.with(|s| *s.borrow_mut() = Some(Rc::clone(&state)));
    let bridge = boa_bridge(&mut ctx);
    let init = ctx
        .eval(Source::from_bytes(DOM_SHIM_JS.as_bytes()))
        .expect("Boa 垫片");
    let init = init.as_callable().cloned().expect("垫片初始化函数");
    let options = ObjectInitializer::new(&mut ctx)
        .property(
            js_string!("randomSeed"),
            1,
            boa_engine::property::Attribute::all(),
        )
        .build();
    let global = ctx.global_object();
    let entry = init
        .call(
            &JsValue::undefined(),
            &[global.into(), bridge.into(), options.into()],
            &mut ctx,
        )
        .expect("Boa 垫片初始化");
    let entry = entry.as_object().cloned().expect("宿主入口");
    s.init = t.elapsed();

    let t = Instant::now();
    ctx.eval(Source::from_bytes(jq.as_bytes()))
        .expect("Boa 加载 jQuery");
    ctx.run_jobs();
    s.load_jq = t.elapsed();

    let t = Instant::now();
    ctx.eval(Source::from_bytes(READY_JS.as_bytes()))
        .expect("Boa ready");
    boa_call(&entry, "fireDomContentLoaded", &[], &mut ctx);
    boa_call(&entry, "fireLoad", &[], &mut ctx);
    boa_settle(&entry, &mut ctx);
    s.ready = t.elapsed();

    let t = Instant::now();
    let target = {
        let st = state.borrow();
        st.dom
            .query_selector(st.dom.document, "#btn")
            .ok()
            .flatten()
            .expect("#btn")
    };
    boa_call(&entry, "dispatchClick", &[id_val(target)], &mut ctx);
    boa_settle(&entry, &mut ctx);
    s.click = t.elapsed();

    assert_eq!(
        panel_display(&state.borrow().dom),
        "block",
        "Boa: jQuery .toggle() 未生效"
    );
    s.peak_bytes = peak_bytes().saturating_sub(base);
    s.retained_bytes = current_bytes().saturating_sub(base);
    drop(entry);
    drop(ctx);
    BOA_STATE.with(|s| s.borrow_mut().take());
    s
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn report(name: &str, samples: &[Sample]) {
    let ms = |f: fn(&Sample) -> Duration| -> f64 {
        median(
            samples
                .iter()
                .map(|s| f(s).as_secs_f64() * 1000.0)
                .collect(),
        )
    };
    let mib = |f: fn(&Sample) -> usize| -> f64 {
        median(samples.iter().map(|s| f(s) as f64 / 1_048_576.0).collect())
    };
    println!(
        "| {name} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} |",
        ms(|s| s.cold_engine),
        ms(|s| s.init),
        ms(|s| s.load_jq),
        ms(|s| s.ready),
        ms(|s| s.click),
        mib(|s| s.peak_bytes),
        mib(|s| s.retained_bytes),
    );
}

/// jQuery 加载 + ready + 点击消耗的 QuickJS 执行步（校准 `instruction_budget` 默认值）。
/// 不执行墙钟，执行步只取决于输入（`ScriptSession::steps_used`），一次运行即得确定的结果，
/// 不再按预算二分；JS 侧按 1000 步、Rust 侧按 1024 步的粒度结算。
fn qjs_step_need(jq: &str) -> u64 {
    let config = ScriptConfig {
        enforce_call_time_limit: false,
        ..ScriptConfig::default()
    };
    let Ok(mut sess) = ScriptSession::new(HTML, config) else {
        return u64::MAX;
    };
    let ok = sess.eval_script(jq).is_ok()
        && sess.eval_script(READY_JS).is_ok()
        && sess.run_document_scripts().is_ok()
        && sess.click("#btn").unwrap_or(false);
    if !ok {
        return u64::MAX;
    }
    sess.steps_used().unwrap_or(u64::MAX)
}

/// 沙箱能力探针：每个探针在独立子进程里跑，栈溢出等进程级崩溃也能被记录。
const PROBES: &[(&str, &str)] = &[
    ("死循环 for(;;){}", "for (;;) {}"),
    (
        "循环套函数调用",
        "function f(){ for (var i = 0; i < 1000000; i++) {} } for (;;) { f(); }",
    ),
    ("灾难回溯正则", "/^(a+)+$/.test('a'.repeat(30) + 'b')"),
    ("大字符串 'x'.repeat(2**28)", "'x'.repeat(2 ** 28).length"),
    ("源码数组嵌套 1 万层", "NEST_ARRAY_10000"),
    ("源码数组嵌套 10 万层", "NEST_ARRAY_100000"),
    ("JSON.parse 10 万层", "NEST_JSON_100000"),
    (
        "JSON.stringify 10 万层",
        "var a = []; for (var i = 0; i < 100000; i++) a = [a]; JSON.stringify(a).length",
    ),
    (
        "String(嵌套数组) 10 万层",
        "var a = []; for (var i = 0; i < 100000; i++) a = [a]; String(a).length",
    ),
];

fn probe_source(code: &str) -> String {
    let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
    match code {
        "NEST_ARRAY_10000" => format!("var x = {}; 'ok'", nest(10_000)),
        "NEST_ARRAY_100000" => format!("var x = {}; 'ok'", nest(100_000)),
        "NEST_JSON_100000" => format!("JSON.parse('{}').length", nest(100_000)),
        other => other.to_owned(),
    }
}

fn short(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn probe_child(engine: &str, idx: usize) {
    let code = probe_source(PROBES[idx].1);
    let limit = Duration::from_secs(2);
    let t = Instant::now();
    let outcome = if engine == "qjs" {
        // 已选定的生产实现：fl_script 默认配置（2 s 墙钟、64 MiB 堆、1 MiB JS 栈、16 MiB 工作线程栈）。
        let mut sess = ScriptSession::new("<html><body></body></html>", ScriptConfig::default())
            .expect("会话");
        match sess.eval_script(&code) {
            Ok(v) => format!("返回 {}", short(&v, 40)),
            Err(e) => format!("报错：{}", short(e.lines().next().unwrap_or(""), 80)),
        }
    } else {
        // Boa 0.20 按 PR #33 的 fl_script 配置：64 MiB 栈的专属线程、循环上限 500 万、递归上限 512；
        // Boa 没有中断回调，宿主等 2 s 后放弃（失控线程在后台继续跑）。
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || {
                let mut ctx = Context::default();
                ctx.runtime_limits_mut().set_loop_iteration_limit(5_000_000);
                ctx.runtime_limits_mut().set_recursion_limit(512);
                let out = match ctx.eval(Source::from_bytes(code.as_bytes())) {
                    Ok(v) => format!(
                        "返回 {}",
                        short(
                            &v.to_string(&mut ctx)
                                .map(|s| s.to_std_string_escaped())
                                .unwrap_or_default(),
                            40
                        )
                    ),
                    Err(e) => format!("报错：{}", short(&e.to_string(), 80)),
                };
                let _ = tx.send(out);
            })
            .expect("线程");
        rx.recv_timeout(limit + Duration::from_millis(200))
            .unwrap_or_else(|_| "**宿主 2.2 s 超时放弃，线程仍在后台运行**".to_owned())
    };
    println!("{outcome}（{:.2} s）", t.elapsed().as_secs_f64());
}

fn probe_parent() {
    let exe = std::env::current_exe().expect("exe");
    println!("| 探针 | Boa 0.20（64 MiB 栈线程，循环 / 递归上限，宿主 2 s 放弃） | QuickJS（fl_script 默认配置） |");
    println!("|---|---|---|");
    for (idx, (name, _)) in PROBES.iter().enumerate() {
        let mut cells = Vec::new();
        for engine in ["boa", "qjs"] {
            let t = Instant::now();
            let out = std::process::Command::new(&exe)
                .args(["--probe-child", engine, &idx.to_string()])
                .output()
                .expect("子进程");
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            let stderr = String::from_utf8_lossy(&out.stderr);
            let cell = if out.status.success() {
                stdout
            } else if stderr.contains("overflowed its stack") {
                format!("**进程崩溃：栈溢出**（{:.2} s）", t.elapsed().as_secs_f64())
            } else {
                format!(
                    "**进程异常退出** {:?}（{:.2} s）",
                    out.status.code(),
                    t.elapsed().as_secs_f64()
                )
            };
            cells.push(cell.replace('|', "\\|"));
        }
        println!("| {name} | {} | {} |", cells[0], cells[1]);
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let first = args
        .next()
        .expect("用法：script-engine-bench <jquery.js> [轮数] | --probe");
    if first == "--probe" {
        probe_parent();
        return;
    }
    if first == "--probe-child" {
        let engine = args.next().expect("engine");
        let idx: usize = args.next().and_then(|s| s.parse().ok()).expect("idx");
        probe_child(&engine, idx);
        // 被放弃的 Boa 线程可能仍在跑（如正则回溯），直接结束子进程。
        std::process::exit(0);
    }
    let path = first;
    let rounds: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(15);
    let jq = std::fs::read_to_string(&path).expect("读取 jQuery");
    println!(
        "jQuery: {path} ({} 字节), 轮数 {rounds}（取中位数）",
        jq.len()
    );

    // 预热一次（页缓存、懒初始化）。
    let _ = bench_boa(&jq);
    let _ = bench_qjs(&jq);
    let mut boa = Vec::new();
    let mut qjs = Vec::new();
    for _ in 0..rounds {
        boa.push(bench_boa(&jq));
        qjs.push(bench_qjs(&jq));
    }
    println!("| 引擎 | 裸引擎冷启动 ms | 引擎+DOM 垫片初始化 ms | 加载 jQuery ms | ready+生命周期 ms | 点击 .toggle() ms | 峰值堆 MiB | 常驻堆 MiB |");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    report("Boa 0.20（最小原生桥）", &boa);
    report("QuickJS（fl_script 会话）", &qjs);
    println!(
        "QuickJS 跑完 jQuery 加载 + ready + 点击消耗执行步 {}",
        qjs_step_need(&jq)
    );

    // 默认执行步预算被死循环耗尽所需的墙钟时间（会话生命周期内的 CPU 总量上限）。
    let config = ScriptConfig {
        call_time_limit: Duration::from_secs(120),
        ..ScriptConfig::default()
    };
    let budget = config.instruction_budget;
    let mut sess = ScriptSession::new(HTML, config).expect("QuickJS 会话");
    let t = Instant::now();
    let err = sess
        .eval_script("function f(){ for (var i = 0; i < 1000000; i++) {} } for (;;) { f(); }")
        .expect_err("应耗尽执行步预算");
    println!(
        "QuickJS 默认执行步预算 {budget} 被死循环耗尽用时 {:.2} s（{err}）",
        t.elapsed().as_secs_f64()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两个引擎各完整跑一遍「垫片初始化 → 加载 jQuery → ready → 点击」，并校验面板切换生效。
    /// Boa 侧建桥时会对照垫片里用到的每个 `native.<名字>`：fl_script 新增桥函数而本基准没跟上时，
    /// 这里在 CI 里就失败，不必等到有人手动跑基准。
    #[test]
    fn both_engines_run_jquery_end_to_end() {
        let jq = include_str!("../../../conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js");
        bench_boa(jq);
        bench_qjs(jq);
    }
}
