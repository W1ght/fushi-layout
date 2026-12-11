//! Issue #18 引擎选型实测：同一份 DOM 子集垫片（`crates/fl_script/src/dom_shim.js`）、同一个 Rust DOM
//! （`fl_script::dom::ScriptDom`）、同一段 jQuery 3.7.1 与同一组操作，分别跑在
//! - Boa 0.20：直接用 `fl_script::ScriptSession`（含工作线程、墙钟 / 指令预算等全部沙箱开销）；
//! - QuickJS（rquickjs 0.11）：本文件内实现同名原生桥，垫片与操作完全相同。
//!
//! 内存用计数型全局分配器统计（QuickJS 通过 `RustAllocator` 也走 Rust 分配器，两边口径一致）。
//!
//! 用法：`cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- <jquery.js> [轮数]`

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use std::time::{Duration, Instant};

use fl_script::dom::{DomError, ScriptDom};
use fl_script::{ScriptConfig, ScriptSession};
use peak_alloc::PeakAlloc;
use rquickjs::allocator::RustAllocator;

use either::Either;
use rquickjs::{Ctx, Function, Object};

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

const DOM_SHIM_JS: &str = include_str!("../../../crates/fl_script/src/dom_shim.js");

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

fn bench_boa(jq: &str) -> Sample {
    let mut s = Sample::default();
    let t = Instant::now();
    let bare = boa_engine::Context::default();
    s.cold_engine = t.elapsed();
    drop(bare);

    let base = reset_peak();
    let config = ScriptConfig {
        call_time_limit: Duration::from_secs(30),
        ..ScriptConfig::default()
    };
    let t = Instant::now();
    let mut sess = ScriptSession::new(HTML, config).expect("Boa 会话");
    s.init = t.elapsed();

    let t = Instant::now();
    sess.eval_script(jq).expect("Boa 加载 jQuery");
    s.load_jq = t.elapsed();

    let t = Instant::now();
    sess.eval_script(READY_JS).expect("Boa ready");
    let report = sess.run_document_scripts().expect("Boa 生命周期");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    s.ready = t.elapsed();

    let t = Instant::now();
    assert!(sess.click("#btn").expect("Boa 点击"));
    s.click = t.elapsed();

    let display = sess.with_dom(panel_display).expect("Boa DOM");
    assert_eq!(display, "block", "Boa: jQuery .toggle() 未生效");
    s.peak_bytes = peak_bytes().saturating_sub(base);
    s.retained_bytes = current_bytes().saturating_sub(base);
    drop(sess);
    s
}

/// QuickJS 侧共享状态：同一个 Rust DOM + 虚拟时钟定时器。
struct QjsState {
    dom: ScriptDom,
    now_ms: u64,
    next_timer: u64,
    timers: BTreeMap<u64, (u64, u64, bool)>,
}

type St = Rc<RefCell<QjsState>>;

fn dom_err(e: &DomError) -> String {
    format!("{}:{e}", e.dom_exception_name())
}

fn id_or_err(r: Result<usize, DomError>) -> Either<i32, String> {
    match r {
        Ok(id) => Either::Left(id as i32),
        Err(e) => Either::Right(dom_err(&e)),
    }
}

fn unit_or_err<T>(r: Result<T, DomError>) -> Option<String> {
    r.err().map(|e| dom_err(&e))
}

fn opt_id(id: Option<usize>) -> i32 {
    id.map_or(-1, |v| v as i32)
}

fn json<T: serde_json_lite::ToJson>(v: T) -> String {
    v.to_json()
}

/// 极简 JSON 输出（避免给基准再引 serde_json）。
mod serde_json_lite {
    pub trait ToJson {
        fn to_json(&self) -> String;
    }
    impl ToJson for Vec<usize> {
        fn to_json(&self) -> String {
            let parts: Vec<String> = self.iter().map(ToString::to_string).collect();
            format!("[{}]", parts.join(","))
        }
    }
    pub fn quote(s: &str) -> String {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }
}

macro_rules! bridge_fn {
    ($ctx:expr, $obj:expr, $st:expr, $name:literal, $f:expr) => {{
        let st = $st.clone();
        let f = $f;
        $obj.set(
            $name,
            Function::new(
                $ctx.clone(),
                move |a: rquickjs::function::Rest<rquickjs::Value>| f(&st, a.0),
            )?,
        )?;
    }};
}

fn arg_i(a: &[rquickjs::Value], i: usize) -> i64 {
    a.get(i).and_then(|v| v.as_number()).unwrap_or(-1.0) as i64
}

fn arg_s(a: &[rquickjs::Value], i: usize) -> String {
    a.get(i)
        .and_then(|v| v.as_string())
        .and_then(|s| s.to_string().ok())
        .unwrap_or_default()
}

fn arg_b(a: &[rquickjs::Value], i: usize) -> bool {
    a.get(i).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn valid(st: &St, id: i64) -> Option<usize> {
    let id = usize::try_from(id).ok()?;
    st.borrow().dom.check_id(id).ok()
}

fn build_bridge<'js>(ctx: &Ctx<'js>, st: &St) -> rquickjs::Result<Object<'js>> {
    let b = Object::new(ctx.clone())?;
    type A<'a> = Vec<rquickjs::Value<'a>>;
    bridge_fn!(ctx, b, st, "getNodeInfoJson", |st: &St, a: A| {
        let id = valid(st, arg_i(&a, 0)).unwrap_or(0);
        let s = st.borrow();
        format!(
            "{{\"nodeType\":{},\"tag\":{}}}",
            s.dom.nodes[id].kind.node_type(),
            serde_json_lite::quote(s.dom.tag_name(id).unwrap_or(""))
        )
    });
    bridge_fn!(ctx, b, st, "getSpecialNode", |st: &St, a: A| {
        opt_id(valid(st, arg_i(&a, 0)).and_then(|d| st.borrow().dom.special_node(d, &arg_s(&a, 1))))
    });
    bridge_fn!(ctx, b, st, "createSubDocument", |st: &St, _a: A| {
        id_or_err(st.borrow_mut().dom.create_sub_document())
    });
    bridge_fn!(ctx, b, st, "createElem", |st: &St, a: A| {
        id_or_err(st.borrow_mut().dom.create_element(&arg_s(&a, 0)))
    });
    bridge_fn!(ctx, b, st, "createText", |st: &St, a: A| {
        id_or_err(st.borrow_mut().dom.create_text(&arg_s(&a, 0)))
    });
    bridge_fn!(ctx, b, st, "createComment", |st: &St, a: A| {
        id_or_err(st.borrow_mut().dom.create_comment(&arg_s(&a, 0)))
    });
    bridge_fn!(ctx, b, st, "createFragment", |st: &St, _a: A| {
        id_or_err(st.borrow_mut().dom.create_fragment())
    });
    let st2 = st.clone();
    b.set(
        "getAttr",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: f64, name: String| -> rquickjs::Result<rquickjs::Value<'js>> {
                let v = valid(&st2, id as i64)
                    .and_then(|id| st2.borrow().dom.attr(id, &name).map(str::to_owned));
                match v {
                    Some(s) => Ok(rquickjs::String::from_str(ctx, &s)?.into_value()),
                    None => Ok(rquickjs::Value::new_null(ctx)),
                }
            },
        )?,
    )?;
    bridge_fn!(ctx, b, st, "setAttr", |st: &St, a: A| {
        if let Some(id) = valid(st, arg_i(&a, 0)) {
            st.borrow_mut()
                .dom
                .set_attr(id, &arg_s(&a, 1), &arg_s(&a, 2));
        }
    });
    bridge_fn!(ctx, b, st, "removeAttr", |st: &St, a: A| {
        if let Some(id) = valid(st, arg_i(&a, 0)) {
            st.borrow_mut().dom.remove_attr(id, &arg_s(&a, 1));
        }
    });
    bridge_fn!(ctx, b, st, "hasAttr", |st: &St, a: A| {
        valid(st, arg_i(&a, 0)).is_some_and(|id| st.borrow().dom.has_attr(id, &arg_s(&a, 1)))
    });
    bridge_fn!(ctx, b, st, "getAttrsJson", |st: &St, a: A| {
        let pairs = valid(st, arg_i(&a, 0))
            .map(|id| st.borrow().dom.attrs_pairs(id))
            .unwrap_or_default();
        let parts: Vec<String> = pairs
            .iter()
            .map(|(k, v)| {
                format!(
                    "[{},{}]",
                    serde_json_lite::quote(k),
                    serde_json_lite::quote(v)
                )
            })
            .collect();
        format!("[{}]", parts.join(","))
    });
    bridge_fn!(ctx, b, st, "getText", |st: &St, a: A| {
        valid(st, arg_i(&a, 0))
            .map(|id| st.borrow().dom.text_content(id))
            .unwrap_or_default()
    });
    bridge_fn!(ctx, b, st, "setText", |st: &St, a: A| {
        let id = arg_i(&a, 0).max(0) as usize;
        unit_or_err(st.borrow_mut().dom.set_text_content(id, &arg_s(&a, 1)))
    });
    bridge_fn!(ctx, b, st, "getInnerHtml", |st: &St, a: A| {
        valid(st, arg_i(&a, 0))
            .map(|id| st.borrow().dom.inner_html(id))
            .unwrap_or_default()
    });
    bridge_fn!(ctx, b, st, "setInnerHtml", |st: &St, a: A| {
        let id = arg_i(&a, 0).max(0) as usize;
        unit_or_err(st.borrow_mut().dom.set_inner_html(id, &arg_s(&a, 1)))
    });
    bridge_fn!(ctx, b, st, "getOuterHtml", |st: &St, a: A| {
        valid(st, arg_i(&a, 0))
            .map(|id| st.borrow().dom.outer_html(id))
            .unwrap_or_default()
    });
    bridge_fn!(ctx, b, st, "getParent", |st: &St, a: A| {
        opt_id(valid(st, arg_i(&a, 0)).and_then(|id| st.borrow().dom.nodes[id].parent))
    });
    bridge_fn!(ctx, b, st, "getSibling", |st: &St, a: A| {
        let delta = arg_i(&a, 1) as i32;
        opt_id(
            valid(st, arg_i(&a, 0)).and_then(|id| st.borrow().dom.sibling(id, delta, arg_b(&a, 2))),
        )
    });
    bridge_fn!(ctx, b, st, "getChildNodesJson", |st: &St, a: A| {
        json(
            valid(st, arg_i(&a, 0))
                .map(|id| st.borrow().dom.nodes[id].children.clone())
                .unwrap_or_default(),
        )
    });
    bridge_fn!(ctx, b, st, "getChildrenJson", |st: &St, a: A| {
        json(
            valid(st, arg_i(&a, 0))
                .map(|id| st.borrow().dom.element_children(id))
                .unwrap_or_default(),
        )
    });
    bridge_fn!(ctx, b, st, "appendChild", |st: &St, a: A| {
        let (p, c) = (arg_i(&a, 0).max(0) as usize, arg_i(&a, 1).max(0) as usize);
        unit_or_err(st.borrow_mut().dom.append_child(p, c))
    });
    bridge_fn!(ctx, b, st, "insertBefore", |st: &St, a: A| {
        let (p, c, r) = (
            arg_i(&a, 0).max(0) as usize,
            arg_i(&a, 1).max(0) as usize,
            arg_i(&a, 2),
        );
        let r = usize::try_from(r).ok();
        unit_or_err(st.borrow_mut().dom.insert_before(p, c, r))
    });
    bridge_fn!(ctx, b, st, "removeChild", |st: &St, a: A| {
        let (p, c) = (arg_i(&a, 0).max(0) as usize, arg_i(&a, 1).max(0) as usize);
        unit_or_err(st.borrow_mut().dom.remove_child(p, c))
    });
    bridge_fn!(ctx, b, st, "replaceChild", |st: &St, a: A| {
        let (p, n, o) = (
            arg_i(&a, 0).max(0) as usize,
            arg_i(&a, 1).max(0) as usize,
            arg_i(&a, 2).max(0) as usize,
        );
        unit_or_err(st.borrow_mut().dom.replace_child(p, n, o))
    });
    bridge_fn!(ctx, b, st, "cloneNode", |st: &St, a: A| {
        let id = arg_i(&a, 0).max(0) as usize;
        id_or_err(st.borrow_mut().dom.clone_node(id, arg_b(&a, 1)))
    });
    bridge_fn!(ctx, b, st, "contains", |st: &St, a: A| {
        match (valid(st, arg_i(&a, 0)), valid(st, arg_i(&a, 1))) {
            (Some(x), Some(y)) => st.borrow().dom.contains(x, y),
            _ => false,
        }
    });
    bridge_fn!(ctx, b, st, "isConnected", |st: &St, a: A| {
        valid(st, arg_i(&a, 0)).is_some_and(|id| st.borrow().dom.is_connected(id))
    });
    bridge_fn!(ctx, b, st, "comparePos", |st: &St, a: A| {
        match (valid(st, arg_i(&a, 0)), valid(st, arg_i(&a, 1))) {
            (Some(x), Some(y)) => i32::from(st.borrow().dom.compare_document_position(x, y)),
            _ => 1,
        }
    });
    bridge_fn!(ctx, b, st, "getById", |st: &St, a: A| {
        opt_id(
            valid(st, arg_i(&a, 0))
                .and_then(|r| st.borrow().dom.get_element_by_id(r, &arg_s(&a, 1))),
        )
    });
    bridge_fn!(ctx, b, st, "getByTagJson", |st: &St, a: A| {
        json(
            valid(st, arg_i(&a, 0))
                .map(|r| st.borrow().dom.get_elements_by_tag_name(r, &arg_s(&a, 1)))
                .unwrap_or_default(),
        )
    });
    bridge_fn!(ctx, b, st, "getByClassJson", |st: &St, a: A| {
        json(
            valid(st, arg_i(&a, 0))
                .map(|r| st.borrow().dom.get_elements_by_class_name(r, &arg_s(&a, 1)))
                .unwrap_or_default(),
        )
    });
    // 选择器错误需要变成 JS SyntaxError：返回 Err 由 rquickjs 抛异常。
    let st2 = st.clone();
    b.set(
        "queryOne",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, root: i32, sel: String| {
            let r = st2.borrow().dom.query_selector(root.max(0) as usize, &sel);
            r.map(opt_id)
                .map_err(|e| rquickjs::Exception::throw_syntax(&ctx, &e))
        })?,
    )?;
    let st2 = st.clone();
    b.set(
        "queryAllJson",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, root: i32, sel: String| {
            let r = st2
                .borrow()
                .dom
                .query_selector_all(root.max(0) as usize, &sel);
            r.map(json)
                .map_err(|e| rquickjs::Exception::throw_syntax(&ctx, &e))
        })?,
    )?;
    let st2 = st.clone();
    b.set(
        "matches",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: i32, sel: String| {
            let dom = &st2.borrow().dom;
            fl_script::selector::matches_selector_list(dom, id.max(0) as usize, &sel)
                .map_err(|e| rquickjs::Exception::throw_syntax(&ctx, &e))
        })?,
    )?;
    bridge_fn!(ctx, b, st, "getComputedStyleJson", |st: &St, a: A| {
        let map = valid(st, arg_i(&a, 0))
            .map(|id| st.borrow().dom.computed_style_map(id))
            .unwrap_or_default();
        let parts: Vec<String> = map
            .iter()
            .map(|(k, v)| {
                format!(
                    "{}:{}",
                    serde_json_lite::quote(k),
                    serde_json_lite::quote(v)
                )
            })
            .collect();
        format!("{{{}}}", parts.join(","))
    });
    bridge_fn!(ctx, b, st, "getRectJson", |st: &St, a: A| {
        let visible = valid(st, arg_i(&a, 0)).is_some_and(|id| {
            let s = st.borrow();
            let dom = &s.dom;
            let mut ok = dom.is_connected(id);
            let mut cur = Some(id);
            while ok {
                let Some(n) = cur else { break };
                if dom.tag_name(n).is_some()
                    && dom.computed_style_map(n).get("display").map(String::as_str) == Some("none")
                {
                    ok = false;
                }
                cur = dom.nodes[n].parent;
            }
            ok
        });
        let (w, h) = if visible { (100, 20) } else { (0, 0) };
        format!("{{\"x\":0,\"y\":0,\"top\":0,\"left\":0,\"width\":{w},\"height\":{h},\"right\":{w},\"bottom\":{h}}}")
    });
    bridge_fn!(ctx, b, st, "activateAnchor", |_st: &St, _a: A| {});
    bridge_fn!(ctx, b, st, "navigate", |_st: &St, _a: A| {});
    bridge_fn!(ctx, b, st, "reportError", |_st: &St, a: A| {
        eprintln!("[qjs] 脚本错误：{}", arg_s(&a, 0));
    });
    bridge_fn!(ctx, b, st, "scheduleTimer", |st: &St, a: A| {
        let delay = a
            .first()
            .and_then(|v| v.as_number())
            .unwrap_or(0.0)
            .max(0.0) as u64;
        let mut s = st.borrow_mut();
        let id = s.next_timer;
        s.next_timer += 1;
        let at = s.now_ms + delay;
        s.timers.insert(id, (at, delay.max(16), arg_b(&a, 1)));
        id as f64
    });
    bridge_fn!(ctx, b, st, "cancelTimer", |st: &St, a: A| {
        let id = a.first().and_then(|v| v.as_number()).unwrap_or(0.0) as u64;
        st.borrow_mut().timers.remove(&id);
    });
    Ok(b)
}

fn qjs_settle<'js>(st: &St, invoke: &Function<'js>) -> rquickjs::Result<()> {
    for _ in 0..256 {
        let next = {
            let mut s = st.borrow_mut();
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
        invoke.call::<_, ()>((next.0 as f64, next.1 as f64))?;
    }
    Ok(())
}

fn bench_qjs(jq: &str) -> Sample {
    let mut s = Sample::default();
    let t = Instant::now();
    let bare_rt = rquickjs::Runtime::new_with_alloc(RustAllocator).expect("qjs rt");
    let bare_ctx = rquickjs::Context::full(&bare_rt).expect("qjs ctx");
    s.cold_engine = t.elapsed();
    drop(bare_ctx);
    drop(bare_rt);

    let base = reset_peak();
    let t = Instant::now();
    let rt = rquickjs::Runtime::new_with_alloc(RustAllocator).expect("qjs rt");
    let ctx = rquickjs::Context::full(&rt).expect("qjs ctx");
    let st: St = Rc::new(RefCell::new(QjsState {
        dom: ScriptDom::parse_document(HTML),
        now_ms: 1_700_000_000_000,
        next_timer: 1,
        timers: BTreeMap::new(),
    }));
    ctx.with(|ctx| -> rquickjs::Result<()> {
        let bridge = build_bridge(&ctx, &st)?;
        let init: Function = ctx.eval(DOM_SHIM_JS)?;
        let options = Object::new(ctx.clone())?;
        options.set("randomSeed", 1)?;
        let entry: Object = init.call((ctx.globals(), bridge, options))?;
        ctx.globals().set("__bench_entry", entry)?;
        Ok(())
    })
    .expect("qjs 垫片");
    s.init = t.elapsed();

    let t = Instant::now();
    ctx.with(|ctx| ctx.eval::<(), _>(jq))
        .expect("qjs 加载 jQuery");
    s.load_jq = t.elapsed();

    let t = Instant::now();
    ctx.with(|ctx| -> rquickjs::Result<()> {
        ctx.eval::<(), _>(READY_JS)?;
        let entry: Object = ctx.globals().get("__bench_entry")?;
        entry
            .get::<_, Function>("fireDomContentLoaded")?
            .call::<_, ()>(())?;
        entry.get::<_, Function>("fireLoad")?.call::<_, ()>(())?;
        qjs_settle(&st, &entry.get("invokeTimer")?)?;
        while ctx.execute_pending_job() {}
        Ok(())
    })
    .expect("qjs ready");
    s.ready = t.elapsed();

    let t = Instant::now();
    ctx.with(|ctx| -> rquickjs::Result<()> {
        let target = {
            let s = st.borrow();
            s.dom
                .query_selector(s.dom.document, "#btn")
                .ok()
                .flatten()
                .expect("#btn")
        };
        let entry: Object = ctx.globals().get("__bench_entry")?;
        entry
            .get::<_, Function>("dispatchClick")?
            .call::<_, ()>((target as i32,))?;
        qjs_settle(&st, &entry.get("invokeTimer")?)?;
        Ok(())
    })
    .expect("qjs 点击");
    s.click = t.elapsed();

    assert_eq!(
        panel_display(&st.borrow().dom),
        "block",
        "QuickJS: jQuery .toggle() 未生效"
    );
    s.peak_bytes = peak_bytes().saturating_sub(base);
    s.retained_bytes = current_bytes().saturating_sub(base);
    let qjs_usage = rt.memory_usage();
    if std::env::var_os("BENCH_VERBOSE").is_some() {
        eprintln!(
            "[qjs] JS_ComputeMemoryUsage: malloc_size={} memory_used_size={}",
            qjs_usage.malloc_size, qjs_usage.memory_used_size
        );
    }
    drop(ctx);
    drop(rt);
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

/// 二分出 jQuery 加载 + ready + 点击所需的最小 Boa 指令预算（校准 `instruction_budget` 默认值）。
fn boa_instruction_need(jq: &str) -> u64 {
    let run = |budget: u64| -> bool {
        let config = ScriptConfig {
            call_time_limit: Duration::from_secs(30),
            instruction_budget: budget,
            ..ScriptConfig::default()
        };
        let Ok(mut sess) = ScriptSession::new(HTML, config) else {
            return false;
        };
        sess.eval_script(jq).is_ok()
            && sess.eval_script(READY_JS).is_ok()
            && sess.run_document_scripts().is_ok()
            && sess.click("#btn").unwrap_or(false)
    };
    let (mut lo, mut hi) = (10_000u64, 100_000_000u64);
    if !run(hi) {
        return u64::MAX;
    }
    while hi - lo > 10_000 {
        let mid = lo + (hi - lo) / 2;
        if run(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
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
    match code {
        "NEST_ARRAY_10000" => format!(
            "var x = {}1{}; 'ok'",
            "[".repeat(10_000),
            "]".repeat(10_000)
        ),
        "NEST_ARRAY_100000" => format!(
            "var x = {}1{}; 'ok'",
            "[".repeat(100_000),
            "]".repeat(100_000)
        ),
        other => other.to_owned(),
    }
}

fn probe_child(engine: &str, idx: usize) {
    let code = probe_source(PROBES[idx].1);
    let limit = Duration::from_secs(2);
    let t = Instant::now();
    let outcome = if engine == "boa" {
        let config = ScriptConfig {
            call_time_limit: limit,
            ..ScriptConfig::default()
        };
        let mut sess = ScriptSession::new("<html><body></body></html>", config).expect("会话");
        match sess.eval_script(&code) {
            Ok(v) => format!("返回 {}", &v[..v.len().min(40)]),
            Err(e) => format!("报错：{}", &e[..e.len().min(120)]),
        }
    } else {
        // QuickJS 跑在 8 MiB 栈的线程上（与 Boa 工作线程同为「专属线程」），开启全部沙箱钩子：
        // 内存上限 64 MiB、JS 栈上限 1 MiB、中断回调按 2 s 墙钟中断。
        let handle = std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(move || {
                let rt = rquickjs::Runtime::new().expect("rt");
                rt.set_memory_limit(64 << 20);
                rt.set_max_stack_size(1 << 20);
                let deadline = Instant::now() + limit;
                rt.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
                let ctx = rquickjs::Context::full(&rt).expect("ctx");
                ctx.with(|ctx| match ctx.eval::<rquickjs::Value, _>(code.as_str()) {
                    Ok(v) => format!(
                        "返回 {}",
                        v.as_string()
                            .and_then(|s| s.to_string().ok())
                            .or_else(|| v.as_number().map(|n| n.to_string()))
                            .or_else(|| v.as_bool().map(|b| b.to_string()))
                            .unwrap_or_else(|| "<值>".to_owned())
                    ),
                    Err(_) => {
                        let exc = ctx.catch();
                        let text = exc
                            .as_exception()
                            .map(|e| e.message().unwrap_or_default())
                            .unwrap_or_else(|| format!("{exc:?}"));
                        format!("报错：{}", &text[..text.len().min(120)])
                    }
                })
            })
            .expect("线程");
        handle.join().unwrap_or_else(|_| "线程 panic".to_owned())
    };
    println!("{outcome}（{:.2} s）", t.elapsed().as_secs_f64());
}

fn probe_parent() {
    let exe = std::env::current_exe().expect("exe");
    println!("| 探针 | Boa 0.20（fl_script，墙钟 2 s，默认配置） | QuickJS（64 MiB 内存上限 / 1 MiB 栈上限 / 2 s 中断） |");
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
        // 被丢弃的 Boa 工作线程可能仍在跑（如正则回溯），直接结束子进程。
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
    report("Boa 0.20（fl_script 会话）", &boa);
    report("QuickJS（rquickjs 0.11）", &qjs);
    println!(
        "Boa 跑完 jQuery 加载 + ready + 点击所需最小指令预算 ≈ {}",
        boa_instruction_need(&jq)
    );

    // 默认指令预算被死循环耗尽所需的墙钟时间（即被宿主丢弃的失控线程最多再跑多久）。
    let config = ScriptConfig {
        call_time_limit: Duration::from_secs(120),
        ..ScriptConfig::default()
    };
    let budget = config.instruction_budget;
    let mut sess = ScriptSession::new(HTML, config).expect("Boa 会话");
    let t = Instant::now();
    let err = sess
        .eval_script("function f(){ for (var i = 0; i < 1000000; i++) {} } for (;;) { f(); }")
        .expect_err("应耗尽指令预算");
    println!(
        "Boa 默认指令预算 {budget} 被死循环耗尽用时 {:.2} s（{err}）",
        t.elapsed().as_secs_f64()
    );
}
