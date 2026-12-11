//! 沙箱 Boa JS 运行时、零 `unsafe` 原生 DOM 桥接、虚拟时钟与宿主协议拦截器。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    js_string, Context, JsArgs, JsNativeError, JsResult, JsValue, NativeFunction, Source,
};
use serde::Serialize;

use crate::dom::{NodeId, ScriptDom};

const DOM_SHIM_JS: &str = include_str!("dom_shim.js");
const VIRTUAL_EPOCH_MS: u64 = 1_700_000_000_000;

/// 词典脚本向宿主（Fushi）发出的受控协议请求（非网络）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum HostAction {
    /// 点击或跳转 `entry://...` 内部词条链接。
    OpenEntry(String),
    /// 点击或跳转 `sound://...` 词典发音资源。
    PlaySound(String),
}

/// 沙箱脚本执行配置。
#[derive(Debug, Clone)]
pub struct ScriptConfig {
    /// 文档所在目录，用于解析相对路径的 `<script src="...">`。
    pub base_dir: Option<PathBuf>,
    /// 允许读取本地脚本的根目录上界（默认同 `base_dir`，防路径穿越）。
    pub allowed_script_root: Option<PathBuf>,
    /// 单次执行最大循环迭代数（防死循环卡死查词弹窗）。
    pub loop_iteration_limit: u64,
    /// 最大 JS 调用栈深度。
    pub recursion_limit: usize,
    /// 虚拟时钟单次结算最大推进毫秒数（用于 jQuery 动画等定时器收尾）。
    pub settle_max_ms: u64,
    /// 虚拟时钟单次结算最大触发回调次数。
    pub settle_max_steps: usize,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            base_dir: None,
            allowed_script_root: None,
            loop_iteration_limit: 5_000_000,
            recursion_limit: 512,
            settle_max_ms: 2_000,
            settle_max_steps: 256,
        }
    }
}

#[derive(Debug, Clone)]
struct TimerEntry {
    fire_at_ms: u64,
    interval_ms: u64,
    repeat: bool,
}

/// 挂载在线程局部表里的会话状态句柄（仅向 Boa `Context` 存入 `u64` 会话 ID，保证零 `unsafe`）。
#[derive(Clone)]
struct HostState {
    inner: Rc<RefCell<HostInner>>,
}

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static ACTIVE_SESSIONS: RefCell<BTreeMap<u64, HostState>> = const { RefCell::new(BTreeMap::new()) };
}

struct HostInner {
    dom: ScriptDom,
    host_actions: Vec<HostAction>,
    virtual_now_ms: u64,
    next_timer_id: u64,
    timers: BTreeMap<u64, TimerEntry>,
}

/// 绑定单篇词典 HTML 文档的沙箱脚本执行会话。
pub struct ScriptSession {
    session_id: u64,
    context: Context,
    state: HostState,
    config: ScriptConfig,
}

impl Drop for ScriptSession {
    fn drop(&mut self) {
        ACTIVE_SESSIONS.with(|map| {
            map.borrow_mut().remove(&self.session_id);
        });
    }
}

impl ScriptSession {
    /// 解析 HTML5 文档并初始化沙箱 Boa 上下文与 DOM 子集。
    pub fn new(html: &str, config: ScriptConfig) -> Result<Self, String> {
        let dom = ScriptDom::parse_document(html);
        let state = HostState {
            inner: Rc::new(RefCell::new(HostInner {
                dom,
                host_actions: Vec::new(),
                virtual_now_ms: VIRTUAL_EPOCH_MS,
                next_timer_id: 1,
                timers: BTreeMap::new(),
            })),
        };
        let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        ACTIVE_SESSIONS.with(|map| {
            map.borrow_mut().insert(session_id, state.clone());
        });

        let mut context = Context::default();
        context
            .runtime_limits_mut()
            .set_loop_iteration_limit(config.loop_iteration_limit);
        context
            .runtime_limits_mut()
            .set_recursion_limit(config.recursion_limit);
        context.insert_data(session_id);

        if let Err(err) = install_native_bridge(&mut context).and_then(|()| {
            context
                .eval(Source::from_bytes(DOM_SHIM_JS.as_bytes()))
                .map(|_| ())
                .map_err(|e| format!("初始化 DOM 子集垫片失败：{e}"))
        }) {
            ACTIVE_SESSIONS.with(|map| {
                map.borrow_mut().remove(&session_id);
            });
            return Err(err);
        }

        Ok(Self {
            session_id,
            context,
            state,
            config,
        })
    }

    /// 按文档顺序执行所有 `<script>`（含本地沙箱 `<script src>`），随后派发
    /// `DOMContentLoaded`、`load` 并结算虚拟定时器。
    pub fn run_document_scripts(&mut self) -> Result<(), String> {
        let scripts = self.state.inner.borrow().dom.collect_scripts();
        for (_nid, src_attr, inline_code, type_attr) in scripts {
            if !is_executable_script_type(type_attr.as_deref()) {
                continue;
            }
            if let Some(src) = src_attr {
                let code = self.load_local_script(&src)?;
                self.eval_script(&code)?;
            } else if !inline_code.trim().is_empty() {
                self.eval_script(&inline_code)?;
            }
        }

        self.eval_script("__fl_internal.fireDomContentLoaded();")?;
        self.eval_script("__fl_internal.fireLoad();")?;
        self.settle_timers()?;
        Ok(())
    }

    /// 在沙箱内执行一段 JS 代码。
    pub fn eval_script(&mut self, code: &str) -> Result<String, String> {
        let val = self
            .context
            .eval(Source::from_bytes(code.as_bytes()))
            .map_err(|e| format!("JS 执行失败：{e}"))?;
        let text = val
            .to_string(&mut self.context)
            .map(|s| s.to_std_string_escaped())
            .unwrap_or_default();
        Ok(text)
    }

    /// 点击匹配 CSS 选择器的首个元素，并结算点击触发的异步回调/动画定时器。
    pub fn click(&mut self, selector: &str) -> Result<bool, String> {
        let sel_json =
            serde_json::to_string(selector).map_err(|e| format!("选择器编码失败：{e}"))?;
        let code = format!("__fl_internal.clickSelector({sel_json})");
        let matched = self.eval_script(&code)? == "true";
        if matched {
            self.settle_timers()?;
        }
        Ok(matched)
    }

    /// 推进虚拟时钟以确定性结算待执行的 `setTimeout` / `requestAnimationFrame` / 动画。
    pub fn settle_timers(&mut self) -> Result<usize, String> {
        let start_ms = self.state.inner.borrow().virtual_now_ms;
        let deadline = start_ms.saturating_add(self.config.settle_max_ms);
        let mut fired = 0usize;

        while fired < self.config.settle_max_steps {
            let next = {
                let mut inner = self.state.inner.borrow_mut();
                let earliest = inner
                    .timers
                    .iter()
                    .filter(|(_, t)| t.fire_at_ms <= deadline)
                    .min_by_key(|(&id, t)| (t.fire_at_ms, id))
                    .map(|(&id, t)| (id, t.clone()));
                let Some((id, entry)) = earliest else {
                    break;
                };
                if entry.fire_at_ms > inner.virtual_now_ms {
                    inner.virtual_now_ms = entry.fire_at_ms;
                }
                let current_now = inner.virtual_now_ms;
                if entry.repeat {
                    if let Some(slot) = inner.timers.get_mut(&id) {
                        slot.fire_at_ms = current_now.saturating_add(entry.interval_ms);
                    }
                } else {
                    inner.timers.remove(&id);
                }
                (id, current_now)
            };

            let code = format!("__fl_internal.invokeTimer({}, {});", next.0, next.1);
            self.eval_script(&code)?;
            fired += 1;
        }
        Ok(fired)
    }

    /// 导出脚本执行后的完整 HTML 文档字符串。
    pub fn serialize_html(&self) -> String {
        self.state.inner.borrow().dom.serialize_document()
    }

    /// 借用当前 DOM 树做只读检查。
    pub fn with_dom<R>(&self, f: impl FnOnce(&ScriptDom) -> R) -> R {
        let inner = self.state.inner.borrow();
        f(&inner.dom)
    }

    /// 读取脚本期间捕获的宿主协议动作（`entry://`、`sound://`）。
    pub fn host_actions(&self) -> Vec<HostAction> {
        self.state.inner.borrow().host_actions.clone()
    }

    /// 清空并返回已记录的宿主协议动作。
    pub fn take_host_actions(&self) -> Vec<HostAction> {
        std::mem::take(&mut self.state.inner.borrow_mut().host_actions)
    }

    fn load_local_script(&self, src: &str) -> Result<String, String> {
        let trimmed = src.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http:")
            || lower.starts_with("https:")
            || lower.starts_with("//")
            || lower.starts_with("ftp:")
        {
            return Err(format!("沙箱拒绝联网加载外链脚本：{trimmed}"));
        }
        let Some(base_dir) = &self.config.base_dir else {
            return Err(format!("未配置本地脚本目录，拒绝加载外链脚本：{trimmed}"));
        };
        let joined = base_dir.join(trimmed);
        let canon = fs::canonicalize(&joined)
            .map_err(|e| format!("找不到本地脚本 {}：{e}", joined.display()))?;
        let root_ref: &Path = self
            .config
            .allowed_script_root
            .as_deref()
            .unwrap_or(base_dir.as_path());
        let canon_root = fs::canonicalize(root_ref)
            .map_err(|e| format!("脚本根目录无效 {}：{e}", root_ref.display()))?;
        if !canon.starts_with(&canon_root) {
            return Err(format!(
                "沙箱拒绝越界路径脚本：{} 不在 {} 内",
                canon.display(),
                canon_root.display()
            ));
        }
        fs::read_to_string(&canon)
            .map_err(|e| format!("读取本地脚本 {} 失败：{e}", canon.display()))
    }
}

fn is_executable_script_type(ty: Option<&str>) -> bool {
    let Some(raw) = ty else {
        return true;
    };
    let t = raw.trim().to_ascii_lowercase();
    t.is_empty()
        || t == "text/javascript"
        || t == "application/javascript"
        || t == "application/x-javascript"
        || t == "text/ecmascript"
}

fn install_native_bridge(ctx: &mut Context) -> Result<(), String> {
    let bridge = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_fn_ptr(native_get_node_info),
            js_string!("getNodeInfoJson"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_special_node),
            js_string!("getSpecialNode"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_create_sub_document),
            js_string!("createSubDocument"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(native_create_elem),
            js_string!("createElem"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_create_text),
            js_string!("createText"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_create_comment),
            js_string!("createComment"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_create_fragment),
            js_string!("createFragment"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_attr),
            js_string!("getAttr"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_set_attr),
            js_string!("setAttr"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(native_remove_attr),
            js_string!("removeAttr"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_has_attr),
            js_string!("hasAttr"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_attrs_json),
            js_string!("getAttrsJson"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_text),
            js_string!("getText"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_set_text),
            js_string!("setText"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_inner_html),
            js_string!("getInnerHtml"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_set_inner_html),
            js_string!("setInnerHtml"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_outer_html),
            js_string!("getOuterHtml"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_parent),
            js_string!("getParent"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_sibling),
            js_string!("getSibling"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_child_nodes_json),
            js_string!("getChildNodesJson"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_children_json),
            js_string!("getChildrenJson"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_append_child),
            js_string!("appendChild"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_insert_before),
            js_string!("insertBefore"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(native_remove_child),
            js_string!("removeChild"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_replace_child),
            js_string!("replaceChild"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(native_clone_node),
            js_string!("cloneNode"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_contains),
            js_string!("contains"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_is_connected),
            js_string!("isConnected"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_compare_pos),
            js_string!("comparePos"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_by_id),
            js_string!("getById"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_by_tag_json),
            js_string!("getByTagJson"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_by_class_json),
            js_string!("getByClassJson"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_query_one),
            js_string!("queryOne"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_query_all_json),
            js_string!("queryAllJson"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_matches),
            js_string!("matches"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_computed_style_json),
            js_string!("getComputedStyleJson"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_get_rect_json),
            js_string!("getRectJson"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_emit_host_action),
            js_string!("emitHostAction"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_schedule_timer),
            js_string!("scheduleTimer"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(native_cancel_timer),
            js_string!("cancelTimer"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(native_now_ms),
            js_string!("nowMs"),
            0,
        )
        .build();

    ctx.register_global_property(js_string!("__fl_dom"), bridge, Attribute::empty())
        .map_err(|e| format!("注册 __fl_dom 桥接对象失败：{e}"))?;
    Ok(())
}

fn state_ref(ctx: &Context) -> JsResult<HostState> {
    let session_id = ctx
        .get_data::<u64>()
        .copied()
        .ok_or_else(|| JsNativeError::error().with_message("缺少会话 ID"))?;
    ACTIVE_SESSIONS.with(|map| {
        map.borrow()
            .get(&session_id)
            .cloned()
            .ok_or_else(|| JsNativeError::error().with_message("会话已销毁").into())
    })
}

fn arg_node_id(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<NodeId> {
    let n = args.get_or_undefined(idx).to_i32(ctx)?;
    if n < 0 {
        return Err(JsNativeError::range().with_message("无效 NodeId").into());
    }
    Ok(n as NodeId)
}

fn arg_str(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(args
        .get_or_undefined(idx)
        .to_string(ctx)?
        .to_std_string_escaped())
}

fn opt_id_to_js(id: Option<NodeId>) -> JsValue {
    match id {
        Some(v) => JsValue::from(v as i32),
        None => JsValue::from(-1),
    }
}

fn native_get_node_info(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let inner = st.inner.borrow();
    let Some(node) = inner.dom.node(id) else {
        return Err(JsNativeError::error().with_message("节点不存在").into());
    };
    let tag = inner.dom.tag_name(id).unwrap_or("");
    let json = serde_json::json!({
        "nodeType": node.kind.node_type(),
        "tag": tag,
    })
    .to_string();
    Ok(JsValue::from(js_string!(json)))
}

fn native_get_special_node(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let doc_id = arg_node_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let inner = st.inner.borrow();
    Ok(opt_id_to_js(inner.dom.special_node(doc_id, &name)))
}

fn native_create_sub_document(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let st = state_ref(ctx)?;
    let id = st.inner.borrow_mut().dom.create_sub_document();
    Ok(JsValue::from(id as i32))
}

fn native_create_elem(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let tag = arg_str(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let id = st.inner.borrow_mut().dom.create_element(&tag);
    Ok(JsValue::from(id as i32))
}

fn native_create_text(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = arg_str(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let id = st.inner.borrow_mut().dom.create_text(&text);
    Ok(JsValue::from(id as i32))
}

fn native_create_comment(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = arg_str(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let id = st.inner.borrow_mut().dom.create_comment(&text);
    Ok(JsValue::from(id as i32))
}

fn native_create_fragment(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let st = state_ref(ctx)?;
    let id = st.inner.borrow_mut().dom.create_fragment();
    Ok(JsValue::from(id as i32))
}

fn native_get_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let inner = st.inner.borrow();
    match inner.dom.attr(id, &name) {
        Some(v) => Ok(JsValue::from(js_string!(v))),
        None => Ok(JsValue::null()),
    }
}

fn native_set_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    let val = arg_str(args, 2, ctx)?;
    let st = state_ref(ctx)?;
    st.inner.borrow_mut().dom.set_attr(id, &name, &val);
    Ok(JsValue::undefined())
}

fn native_remove_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    st.inner.borrow_mut().dom.remove_attr(id, &name);
    Ok(JsValue::undefined())
}

fn native_has_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let has = st.inner.borrow().dom.has_attr(id, &name);
    Ok(JsValue::from(has))
}

fn native_get_attrs_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let pairs = st.inner.borrow().dom.attrs_pairs(id);
    let json = serde_json::to_string(&pairs).unwrap_or_else(|_| "[]".to_owned());
    Ok(JsValue::from(js_string!(json)))
}

fn native_get_text(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let text = st.inner.borrow().dom.text_content(id);
    Ok(JsValue::from(js_string!(text)))
}

fn native_set_text(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let val = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    st.inner.borrow_mut().dom.set_text_content(id, &val);
    Ok(JsValue::undefined())
}

fn native_get_inner_html(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let html = st.inner.borrow().dom.inner_html(id);
    Ok(JsValue::from(js_string!(html)))
}

fn native_set_inner_html(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let html = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    st.inner.borrow_mut().dom.set_inner_html(id, &html);
    Ok(JsValue::undefined())
}

fn native_get_outer_html(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let html = st.inner.borrow().dom.outer_html(id);
    Ok(JsValue::from(js_string!(html)))
}

fn native_get_parent(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let parent = st.inner.borrow().dom.node(id).and_then(|n| n.parent);
    Ok(opt_id_to_js(parent))
}

fn native_get_sibling(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let delta = args.get_or_undefined(1).to_i32(ctx)?;
    let elems_only = args.get_or_undefined(2).to_boolean();
    let st = state_ref(ctx)?;
    let sib = st.inner.borrow().dom.sibling(id, delta, elems_only);
    Ok(opt_id_to_js(sib))
}

fn native_get_child_nodes_json(
    _: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let children = st
        .inner
        .borrow()
        .dom
        .node(id)
        .map(|n| n.children.clone())
        .unwrap_or_default();
    let json = serde_json::to_string(&children).unwrap_or_else(|_| "[]".to_owned());
    Ok(JsValue::from(js_string!(json)))
}

fn native_get_children_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let children = st.inner.borrow().dom.element_children(id);
    let json = serde_json::to_string(&children).unwrap_or_else(|_| "[]".to_owned());
    Ok(JsValue::from(js_string!(json)))
}

fn native_append_child(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_node_id(args, 0, ctx)?;
    let child = arg_node_id(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    st.inner.borrow_mut().dom.append_child(parent, child);
    Ok(JsValue::undefined())
}

fn native_insert_before(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_node_id(args, 0, ctx)?;
    let child = arg_node_id(args, 1, ctx)?;
    let ref_raw = args.get_or_undefined(2).to_i32(ctx)?;
    let ref_child = if ref_raw < 0 {
        None
    } else {
        Some(ref_raw as NodeId)
    };
    let st = state_ref(ctx)?;
    st.inner
        .borrow_mut()
        .dom
        .insert_before(parent, child, ref_child);
    Ok(JsValue::undefined())
}

fn native_remove_child(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_node_id(args, 0, ctx)?;
    let child = arg_node_id(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    st.inner.borrow_mut().dom.remove_child(parent, child);
    Ok(JsValue::undefined())
}

fn native_replace_child(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_node_id(args, 0, ctx)?;
    let new_c = arg_node_id(args, 1, ctx)?;
    let old_c = arg_node_id(args, 2, ctx)?;
    let st = state_ref(ctx)?;
    st.inner
        .borrow_mut()
        .dom
        .replace_child(parent, new_c, old_c);
    Ok(JsValue::undefined())
}

fn native_clone_node(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let deep = args.get_or_undefined(1).to_boolean();
    let st = state_ref(ctx)?;
    let cloned = st.inner.borrow_mut().dom.clone_node(id, deep);
    Ok(JsValue::from(cloned as i32))
}

fn native_contains(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let a = arg_node_id(args, 0, ctx)?;
    let b = arg_node_id(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let result = st.inner.borrow().dom.contains(a, b);
    Ok(JsValue::from(result))
}

fn native_is_connected(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let connected = st.inner.borrow().dom.is_connected(id);
    Ok(JsValue::from(connected))
}

fn native_compare_pos(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let a = arg_node_id(args, 0, ctx)?;
    let b = arg_node_id(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let mask = st.inner.borrow().dom.compare_document_position(a, b);
    Ok(JsValue::from(i32::from(mask)))
}

fn native_get_by_id(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node_id(args, 0, ctx)?;
    let target = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let found = st.inner.borrow().dom.get_element_by_id(root, &target);
    Ok(opt_id_to_js(found))
}

fn native_get_by_tag_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node_id(args, 0, ctx)?;
    let tag = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let ids = st.inner.borrow().dom.get_elements_by_tag_name(root, &tag);
    let json = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_owned());
    Ok(JsValue::from(js_string!(json)))
}

fn native_get_by_class_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node_id(args, 0, ctx)?;
    let cls = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let ids = st.inner.borrow().dom.get_elements_by_class_name(root, &cls);
    let json = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_owned());
    Ok(JsValue::from(js_string!(json)))
}

fn native_query_one(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node_id(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let found = st
        .inner
        .borrow()
        .dom
        .query_selector(root, &sel)
        .map_err(|e| JsNativeError::syntax().with_message(e))?;
    Ok(opt_id_to_js(found))
}

fn native_query_all_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node_id(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let ids = st
        .inner
        .borrow()
        .dom
        .query_selector_all(root, &sel)
        .map_err(|e| JsNativeError::syntax().with_message(e))?;
    let json = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_owned());
    Ok(JsValue::from(js_string!(json)))
}

fn native_matches(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    let st = state_ref(ctx)?;
    let ok = crate::selector::matches_selector_list(&st.inner.borrow().dom, id, &sel)
        .map_err(|e| JsNativeError::syntax().with_message(e))?;
    Ok(JsValue::from(ok))
}

fn native_get_computed_style_json(
    _: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let map = st.inner.borrow().dom.computed_style_map(id);
    let json = serde_json::to_string(&map).unwrap_or_else(|_| "{}".to_owned());
    Ok(JsValue::from(js_string!(json)))
}

fn native_get_rect_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node_id(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    let inner = st.inner.borrow();
    // 若节点未挂树或自身/祖先 display: none 则返回全零框（对齐 jQuery `:visible` 判定）。
    let mut visible = inner.dom.is_connected(id);
    let mut cur = Some(id);
    while visible {
        let Some(nid) = cur else { break };
        if inner.dom.tag_name(nid).is_some() {
            let cs = inner.dom.computed_style_map(nid);
            if cs.get("display").map(String::as_str) == Some("none") {
                visible = false;
                break;
            }
        }
        cur = inner.dom.node(nid).and_then(|n| n.parent);
    }
    let (w, h) = if visible { (100.0, 20.0) } else { (0.0, 0.0) };
    let json = serde_json::json!({
        "x": 0.0,
        "y": 0.0,
        "top": 0.0,
        "left": 0.0,
        "width": w,
        "height": h,
        "right": w,
        "bottom": h
    })
    .to_string();
    Ok(JsValue::from(js_string!(json)))
}

fn native_emit_host_action(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let href = arg_str(args, 0, ctx)?;
    let st = state_ref(ctx)?;
    if let Some(target) = href.strip_prefix("entry://") {
        st.inner
            .borrow_mut()
            .host_actions
            .push(HostAction::OpenEntry(target.to_owned()));
    } else if let Some(sound) = href.strip_prefix("sound://") {
        st.inner
            .borrow_mut()
            .host_actions
            .push(HostAction::PlaySound(sound.to_owned()));
    }
    Ok(JsValue::undefined())
}

fn native_schedule_timer(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let delay = args.get_or_undefined(0).to_number(ctx)?;
    let repeat = args.get_or_undefined(1).to_boolean();
    let delay_ms = if delay.is_finite() && delay >= 0.0 {
        delay.round() as u64
    } else {
        0
    };
    let st = state_ref(ctx)?;
    let mut inner = st.inner.borrow_mut();
    let id = inner.next_timer_id;
    inner.next_timer_id += 1;
    let fire_at_ms = inner.virtual_now_ms.saturating_add(delay_ms);
    inner.timers.insert(
        id,
        TimerEntry {
            fire_at_ms,
            interval_ms: delay_ms.max(16),
            repeat,
        },
    );
    Ok(JsValue::from(id as f64))
}

fn native_cancel_timer(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args.get_or_undefined(0).to_number(ctx)?;
    if id.is_finite() && id >= 1.0 {
        let st = state_ref(ctx)?;
        st.inner.borrow_mut().timers.remove(&(id as u64));
    }
    Ok(JsValue::undefined())
}

fn native_now_ms(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let st = state_ref(ctx)?;
    let now = st.inner.borrow().virtual_now_ms;
    Ok(JsValue::from(now as f64))
}
