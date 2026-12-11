//! 沙箱 Boa JS 运行时：独立工作线程、墙钟 / 指令预算、零 `unsafe` 私有原生 DOM 桥、
//! 虚拟时钟与只在用户点击时生效的宿主协议拦截。
//!
//! 结构：[`ScriptSession`] 是宿主侧句柄，真正的 Boa `Context` 与 DOM 住在会话专属的工作线程里，
//! 每次宿主调用通过通道发请求并按 [`ScriptConfig::call_time_limit`] 限时等待。超时或指令预算
//! 耗尽时会话被整体作废（工作线程被通知取消并丢弃，宿主立即拿回控制权）。

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::task::{Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

use boa_engine::context::{ContextBuilder, HostHooks};
use boa_engine::object::ObjectInitializer;
use boa_engine::{
    js_string, Context, JsArgs, JsError, JsNativeError, JsObject, JsResult, JsValue,
    NativeFunction, Script, Source,
};
use serde::Serialize;

use crate::dom::{DomError, NodeId, ScriptDom};

const DOM_SHIM_JS: &str = include_str!("dom_shim.js");
const VIRTUAL_EPOCH_MS: u64 = 1_700_000_000_000;
/// 顶层脚本每执行这么多「指令成本」让出一次，检查墙钟截止时间。
const YIELD_BUDGET: u32 = 4_096;
/// 宿主等待工作线程时在墙钟上限之外多给的宽限（让工作线程先自行报超时）。
const HOST_WAIT_GRACE: Duration = Duration::from_millis(200);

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
    /// 单个调用帧内单个循环的最大迭代数（Boa `RuntimeLimits`，快速打断朴素死循环）。
    pub loop_iteration_limit: u64,
    /// 最大 JS 调用栈深度。
    pub recursion_limit: usize,
    /// 每次宿主调用（执行脚本、点击、结算定时器等）的墙钟上限；超时后会话作废。
    pub call_time_limit: Duration,
    /// 整个会话生命周期内可执行的字节码指令总数（同步 / 异步、回调内外都计数）；耗尽后会话作废。
    pub instruction_budget: u64,
    /// DOM 节点总数上限（含解析出的初始文档；脚本创建节点超限时抛 `QuotaExceededError`）。
    pub max_dom_nodes: usize,
    /// 脚本插入节点后允许的最大 DOM 嵌套深度。
    pub max_dom_depth: usize,
    /// 单个 `ArrayBuffer` / `SharedArrayBuffer` 的最大字节数。
    pub max_array_buffer_bytes: u64,
    /// 单个本地脚本文件的最大字节数。
    pub max_script_bytes: u64,
    /// 宿主动作队列上限（每次用户点击最多产生 1 个宿主动作）。
    pub max_host_actions: usize,
    /// 工作线程栈大小（字节）。所有 DOM 遍历都是迭代的，此值只服务于 JS 解析 / 调用的原生递归。
    pub worker_stack_size: usize,
    /// 虚拟时钟单次结算最大推进毫秒数（用于 jQuery 动画等定时器收尾）。
    pub settle_max_ms: u64,
    /// 虚拟时钟单次结算最大触发回调次数。
    pub settle_max_steps: usize,
    /// `Math.random` 的固定种子（确定性）。
    pub random_seed: u32,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            base_dir: None,
            allowed_script_root: None,
            loop_iteration_limit: 5_000_000,
            recursion_limit: 512,
            call_time_limit: Duration::from_secs(2),
            instruction_budget: 100_000_000,
            max_dom_nodes: 200_000,
            max_dom_depth: 512,
            max_array_buffer_bytes: 16 * 1024 * 1024,
            max_script_bytes: 4 * 1024 * 1024,
            max_host_actions: 64,
            worker_stack_size: 64 * 1024 * 1024,
            settle_max_ms: 2_000,
            settle_max_steps: 256,
            random_seed: 0x5eed_f1a5,
        }
    }
}

/// 一次文档脚本运行的结果：脚本 / 监听器 / 定时器报出的错误（不中断后续脚本，与浏览器一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptReport {
    /// 按发生顺序记录的错误文本。
    pub errors: Vec<String>,
}

/// 绑定单篇词典 HTML 文档的沙箱脚本执行会话（宿主侧句柄，可跨线程移动）。
pub struct ScriptSession {
    requests: Option<mpsc::Sender<Envelope>>,
    worker: Option<thread::JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    dead: Option<String>,
    call_time_limit: Duration,
}

impl Drop for ScriptSession {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // 关闭请求通道，空闲的工作线程会随之退出；已超时作废的线程不等待（detach）。
        self.requests.take();
        if self.dead.is_none() {
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }
}

impl ScriptSession {
    /// 解析 HTML5 文档并在专属工作线程中初始化沙箱 Boa 上下文与 DOM 子集。
    pub fn new(html: &str, config: ScriptConfig) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (req_tx, req_rx) = mpsc::channel::<Envelope>();
        let (init_tx, init_rx) = mpsc::channel::<Result<(), String>>();
        let html_owned = html.to_owned();
        let worker_cancel = Arc::clone(&cancel);
        let worker_config = config.clone();
        let handle = thread::Builder::new()
            .name("fl_script-worker".to_owned())
            .stack_size(config.worker_stack_size)
            .spawn(move || worker_main(html_owned, worker_config, worker_cancel, init_tx, req_rx))
            .map_err(|e| format!("无法启动脚本工作线程：{e}"))?;

        let mut session = Self {
            requests: Some(req_tx),
            worker: Some(handle),
            cancel,
            dead: None,
            call_time_limit: config.call_time_limit,
        };
        match init_rx.recv_timeout(config.call_time_limit + HOST_WAIT_GRACE) {
            Ok(Ok(())) => Ok(session),
            Ok(Err(e)) => {
                session.dead = Some(e.clone());
                Err(e)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let msg = session.abandon("初始化");
                Err(msg)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                session.dead = Some("脚本工作线程异常退出".to_owned());
                Err("脚本工作线程异常退出".to_owned())
            }
        }
    }

    /// 按文档顺序执行所有 `<script>`（含本地沙箱 `<script src>`），随后派发
    /// `DOMContentLoaded`、`load` 并结算虚拟定时器。
    ///
    /// 单个脚本报错 / 找不到 `src` 不会中断后续脚本与生命周期事件，错误收集在返回的
    /// [`ScriptReport`] 里；只有会话级失败（超时、指令预算耗尽）才返回 `Err`。
    pub fn run_document_scripts(&mut self) -> Result<ScriptReport, String> {
        match self.call(Request::RunDocumentScripts)? {
            Reply::Report(r) => Ok(r),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 在沙箱内执行一段 JS 代码，返回结果的字符串形式；JS 异常以 `Err` 返回。
    pub fn eval_script(&mut self, code: &str) -> Result<String, String> {
        match self.call(Request::Eval(code.to_owned()))? {
            Reply::Text(Ok(s)) => Ok(s),
            Reply::Text(Err(e)) => Err(e),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 模拟用户点击匹配 CSS 选择器的首个元素（匹配在 Rust 侧完成，脚本无法篡改），
    /// 并结算点击触发的异步回调 / 动画定时器。只有这条路径能产生 [`HostAction`]。
    pub fn click(&mut self, selector: &str) -> Result<bool, String> {
        match self.call(Request::Click(selector.to_owned()))? {
            Reply::Bool(Ok(b)) => Ok(b),
            Reply::Bool(Err(e)) => Err(e),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 推进虚拟时钟以确定性结算待执行的 `setTimeout` / `requestAnimationFrame` / 动画。
    pub fn settle_timers(&mut self) -> Result<usize, String> {
        match self.call(Request::Settle)? {
            Reply::Count(n) => Ok(n),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 导出脚本执行后的完整 HTML 文档字符串。
    pub fn serialize_html(&mut self) -> Result<String, String> {
        match self.call(Request::Serialize)? {
            Reply::Html(s) => Ok(s),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 取当前 DOM 树快照做只读检查。
    pub fn with_dom<R>(&mut self, f: impl FnOnce(&ScriptDom) -> R) -> Result<R, String> {
        match self.call(Request::Snapshot)? {
            Reply::Dom(dom) => Ok(f(&dom)),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 读取用户点击期间捕获的宿主协议动作（`entry://`、`sound://`）。
    pub fn host_actions(&mut self) -> Result<Vec<HostAction>, String> {
        match self.call(Request::HostActions { take: false })? {
            Reply::Actions(a) => Ok(a),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 清空并返回已记录的宿主协议动作。
    pub fn take_host_actions(&mut self) -> Result<Vec<HostAction>, String> {
        match self.call(Request::HostActions { take: true })? {
            Reply::Actions(a) => Ok(a),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 清空并返回自上次读取以来脚本 / 监听器 / 定时器报出的错误。
    pub fn take_script_errors(&mut self) -> Result<Vec<String>, String> {
        match self.call(Request::TakeErrors)? {
            Reply::Errors(e) => Ok(e),
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 会话是否已因超时 / 预算耗尽 / 工作线程退出而作废。
    pub fn is_dead(&self) -> bool {
        self.dead.is_some()
    }

    fn call(&mut self, request: Request) -> Result<Reply, String> {
        if let Some(reason) = &self.dead {
            return Err(format!("脚本会话已作废：{reason}"));
        }
        let Some(requests) = &self.requests else {
            return Err("脚本会话已关闭".to_owned());
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        if requests.send((request, reply_tx)).is_err() {
            self.dead = Some("脚本工作线程已退出".to_owned());
            return Err("脚本工作线程已退出".to_owned());
        }
        match reply_rx.recv_timeout(self.call_time_limit + HOST_WAIT_GRACE) {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(fatal)) => {
                self.dead = Some(fatal.clone());
                Err(fatal)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => Err(self.abandon("调用")),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.dead = Some("脚本工作线程异常退出".to_owned());
                Err("脚本工作线程异常退出".to_owned())
            }
        }
    }

    /// 宿主侧超时：通知工作线程取消并丢弃它（不 join），会话作废。
    fn abandon(&mut self, what: &str) -> String {
        self.cancel.store(true, Ordering::Relaxed);
        self.requests.take();
        self.worker.take();
        let msg = format!(
            "脚本{what}超过墙钟上限 {} ms，会话已作废",
            self.call_time_limit.as_millis()
        );
        self.dead = Some(msg.clone());
        msg
    }
}

enum Request {
    Eval(String),
    RunDocumentScripts,
    Click(String),
    Settle,
    Serialize,
    Snapshot,
    HostActions { take: bool },
    TakeErrors,
}

enum Reply {
    Text(Result<String, String>),
    Report(ScriptReport),
    Bool(Result<bool, String>),
    Count(usize),
    Html(String),
    Dom(Box<ScriptDom>),
    Actions(Vec<HostAction>),
    Errors(Vec<String>),
}

/// 请求与其应答通道；应答 `Err` 表示会话级致命错误（工作线程随即退出）。
type Envelope = (Request, mpsc::Sender<Result<Reply, String>>);

#[derive(Debug, Clone)]
struct TimerEntry {
    fire_at_ms: u64,
    interval_ms: u64,
    repeat: bool,
}

/// 工作线程内的宿主状态（只在该线程内访问）。
struct HostInner {
    dom: ScriptDom,
    config: ScriptConfig,
    host_actions: Vec<HostAction>,
    errors: Vec<String>,
    virtual_now_ms: u64,
    next_timer_id: u64,
    timers: BTreeMap<u64, TimerEntry>,
    /// 已开始执行（或按规范不应再执行）的 `<script>` 元素。
    started_scripts: HashSet<NodeId>,
    /// 动态插入、待异步执行的外链 `<script src>`。
    pending_external: VecDeque<NodeId>,
    /// 当前用户激活剩余可产生的宿主动作数；`None` 表示不在用户点击中。
    activation: Option<usize>,
}

thread_local! {
    static WORKER_STATE: RefCell<Option<Rc<RefCell<HostInner>>>> = const { RefCell::new(None) };
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
    static VIRTUAL_NOW_MS: Cell<u64> = const { Cell::new(VIRTUAL_EPOCH_MS) };
    static ARRAY_BUFFER_LIMIT: Cell<u64> = const { Cell::new(0) };
}

/// 确定性宿主钩子：`Date` 取虚拟时钟、时区固定 UTC、限制 `ArrayBuffer` 大小。
struct FlHooks;

impl HostHooks for FlHooks {
    fn utc_now(&self) -> i64 {
        i64::try_from(VIRTUAL_NOW_MS.with(Cell::get)).unwrap_or(i64::MAX)
    }

    fn local_timezone_offset_seconds(&self, _unix_time_seconds: i64) -> i32 {
        0
    }

    fn max_buffer_size(&self, _context: &mut Context) -> u64 {
        ARRAY_BUFFER_LIMIT.with(Cell::get)
    }
}

static FL_HOOKS: FlHooks = FlHooks;

/// 墙钟截止或宿主取消时返回不可被 JS `catch` 的错误。
fn check_deadline() -> JsResult<()> {
    let cancelled = CANCEL.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    });
    let expired = DEADLINE
        .with(Cell::get)
        .is_some_and(|d| Instant::now() >= d);
    if cancelled || expired {
        return Err(JsNativeError::runtime_limit()
            .with_message("脚本执行超过墙钟上限")
            .into());
    }
    Ok(())
}

fn deadline_passed() -> bool {
    check_deadline().is_err()
}

fn current_state() -> JsResult<Rc<RefCell<HostInner>>> {
    WORKER_STATE.with(|s| s.borrow().clone()).ok_or_else(|| {
        JsNativeError::error()
            .with_message("脚本会话未初始化")
            .into()
    })
}

/// 在宿主状态上执行闭包：先检查墙钟，再以 `try_borrow_mut` 取状态（重入时报错而非 panic）。
fn with_inner<R>(f: impl FnOnce(&mut HostInner) -> R) -> JsResult<R> {
    check_deadline()?;
    let st = current_state()?;
    let mut guard = st
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("宿主状态重入"))?;
    Ok(f(&mut guard))
}

/// 宿主入口（由垫片闭包返回、Rust 持有引用，不在任何全局对象上）。
struct HostEntry {
    fire_dom_content_loaded: JsObject,
    fire_load: JsObject,
    dispatch_click: JsObject,
    invoke_timer: JsObject,
}

/// 脚本执行失败的分类。
enum ExecError {
    /// 普通 JS 异常或单帧运行时上限：记录后继续。
    Script(String),
    /// 墙钟超时 / 指令预算耗尽：会话作废。
    Fatal(String),
}

struct Worker {
    context: Context,
    state: Rc<RefCell<HostInner>>,
    entry: HostEntry,
}

fn worker_main(
    html: String,
    config: ScriptConfig,
    cancel: Arc<AtomicBool>,
    init_tx: mpsc::Sender<Result<(), String>>,
    requests: mpsc::Receiver<Envelope>,
) {
    CANCEL.with(|c| *c.borrow_mut() = Some(cancel));
    ARRAY_BUFFER_LIMIT.with(|c| c.set(config.max_array_buffer_bytes));
    DEADLINE.with(|d| d.set(Some(Instant::now() + config.call_time_limit)));
    let mut worker = match Worker::new(&html, config) {
        Ok(w) => w,
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };
    DEADLINE.with(|d| d.set(None));
    if init_tx.send(Ok(())).is_err() {
        return;
    }
    drop(html);

    while let Ok((request, reply)) = requests.recv() {
        let limit = worker.state.borrow().config.call_time_limit;
        DEADLINE.with(|d| d.set(Some(Instant::now() + limit)));
        let result = worker.handle(request);
        DEADLINE.with(|d| d.set(None));
        let fatal = result.is_err();
        if reply.send(result).is_err() || fatal {
            break;
        }
    }
    WORKER_STATE.with(|s| s.borrow_mut().take());
}

impl Worker {
    fn new(html: &str, config: ScriptConfig) -> Result<Self, String> {
        let mut dom = ScriptDom::parse_document(html);
        if dom.nodes.len() > config.max_dom_nodes {
            return Err(format!(
                "文档节点数 {} 超出上限 {}",
                dom.nodes.len(),
                config.max_dom_nodes
            ));
        }
        dom.set_limits(config.max_dom_nodes, config.max_dom_depth);
        // 解析器插入的脚本由 run_document_scripts 按序执行，先标记为已开始，避免被移动时重复执行。
        let started_scripts: HashSet<NodeId> =
            dom.script_elements_in(dom.document).into_iter().collect();

        let mut context = ContextBuilder::new()
            .host_hooks(&FL_HOOKS)
            .instructions_remaining(
                usize::try_from(config.instruction_budget).unwrap_or(usize::MAX),
            )
            .build()
            .map_err(|e| format!("创建 JS 上下文失败：{e}"))?;
        context
            .runtime_limits_mut()
            .set_loop_iteration_limit(config.loop_iteration_limit);
        context
            .runtime_limits_mut()
            .set_recursion_limit(config.recursion_limit);

        let random_seed = config.random_seed;
        let state = Rc::new(RefCell::new(HostInner {
            dom,
            config,
            host_actions: Vec::new(),
            errors: Vec::new(),
            virtual_now_ms: VIRTUAL_EPOCH_MS,
            next_timer_id: 1,
            timers: BTreeMap::new(),
            started_scripts,
            pending_external: VecDeque::new(),
            activation: None,
        }));
        WORKER_STATE.with(|s| *s.borrow_mut() = Some(Rc::clone(&state)));
        VIRTUAL_NOW_MS.with(|c| c.set(VIRTUAL_EPOCH_MS));

        let entry = install_shim(&mut context, random_seed).map_err(|e| {
            format!(
                "初始化 DOM 子集垫片失败：{}",
                js_error_text(&e, &mut context)
            )
        })?;
        Ok(Self {
            context,
            state,
            entry,
        })
    }

    fn handle(&mut self, request: Request) -> Result<Reply, String> {
        match request {
            Request::Eval(code) => match self.eval_top_level(&code) {
                Ok(text) => Ok(Reply::Text(Ok(text))),
                Err(ExecError::Script(msg)) => Ok(Reply::Text(Err(msg))),
                Err(ExecError::Fatal(msg)) => Err(msg),
            },
            Request::RunDocumentScripts => self.run_document_scripts().map(Reply::Report),
            Request::Click(selector) => self.click(&selector).map(Reply::Bool),
            Request::Settle => self.settle_timers().map(Reply::Count),
            Request::Serialize => Ok(Reply::Html(self.state.borrow().dom.serialize_document())),
            Request::Snapshot => Ok(Reply::Dom(Box::new(self.state.borrow().dom.clone()))),
            Request::HostActions { take } => {
                let mut inner = self.state.borrow_mut();
                Ok(Reply::Actions(if take {
                    std::mem::take(&mut inner.host_actions)
                } else {
                    inner.host_actions.clone()
                }))
            }
            Request::TakeErrors => Ok(Reply::Errors(std::mem::take(
                &mut self.state.borrow_mut().errors,
            ))),
        }
    }

    /// 以「让出预算」方式执行顶层脚本：每 [`YIELD_BUDGET`] 指令成本检查一次墙钟，超时即丢弃。
    fn eval_top_level(&mut self, code: &str) -> Result<String, ExecError> {
        let script = Script::parse(Source::from_bytes(code.as_bytes()), None, &mut self.context)
            .map_err(|e| ExecError::Script(format!("JS 语法错误：{e}")))?;
        let outcome = {
            let mut fut = pin!(script.evaluate_async_with_budget(&mut self.context, YIELD_BUDGET));
            let mut cx = std::task::Context::from_waker(Waker::noop());
            loop {
                match fut.as_mut().poll(&mut cx) {
                    Poll::Ready(r) => break Some(r),
                    Poll::Pending => {
                        if deadline_passed() {
                            break None;
                        }
                    }
                }
            }
        };
        // 截止时 VM 停在半途，状态不可再用：会话作废。
        let Some(result) = outcome else {
            return Err(ExecError::Fatal(
                "脚本执行超过墙钟上限，会话已作废".to_owned(),
            ));
        };
        let value = result.map_err(|e| self.classify(&e))?;
        self.context.run_jobs();
        Ok(value
            .to_string(&mut self.context)
            .map(|s| s.to_std_string_escaped())
            .unwrap_or_default())
    }

    fn classify(&mut self, err: &JsError) -> ExecError {
        let exhausted = err
            .as_native()
            .is_some_and(JsNativeError::is_no_instructions_remain);
        if exhausted {
            return ExecError::Fatal("脚本耗尽会话指令预算，会话已作废".to_owned());
        }
        if deadline_passed() {
            return ExecError::Fatal("脚本执行超过墙钟上限，会话已作废".to_owned());
        }
        ExecError::Script(format!(
            "JS 执行失败：{}",
            js_error_text(err, &mut self.context)
        ))
    }

    /// 调用宿主入口函数；普通错误记入错误列表，致命错误上抛。
    fn call_entry(&mut self, func: &JsObject, args: &[JsValue]) -> Result<(), String> {
        let result = func.call(&JsValue::undefined(), args, &mut self.context);
        let outcome = match result {
            Ok(_) => Ok(()),
            Err(e) => match self.classify(&e) {
                ExecError::Script(msg) => {
                    self.state.borrow_mut().errors.push(msg);
                    Ok(())
                }
                ExecError::Fatal(msg) => Err(msg),
            },
        };
        self.context.run_jobs();
        outcome
    }

    fn run_document_scripts(&mut self) -> Result<ScriptReport, String> {
        let errors_before = self.state.borrow().errors.len();
        let scripts = {
            let inner = self.state.borrow();
            inner.dom.script_elements_in(inner.dom.document)
        };
        for id in scripts {
            let source = {
                let inner = self.state.borrow();
                // 被前面的脚本移出文档的脚本不再执行。
                if !inner.dom.is_connected(id) {
                    continue;
                }
                script_source(&inner, id)
            };
            match source {
                ScriptSource::Skip => {}
                ScriptSource::Error(msg) => self.state.borrow_mut().errors.push(msg),
                ScriptSource::Code(code) => match self.eval_top_level(&code) {
                    Ok(_) => {}
                    Err(ExecError::Script(msg)) => self.state.borrow_mut().errors.push(msg),
                    Err(ExecError::Fatal(msg)) => return Err(msg),
                },
            }
        }

        let dcl = self.entry.fire_dom_content_loaded.clone();
        self.call_entry(&dcl, &[])?;
        let load = self.entry.fire_load.clone();
        self.call_entry(&load, &[])?;
        self.settle_timers()?;
        let errors = self.state.borrow().errors[errors_before..].to_vec();
        Ok(ScriptReport { errors })
    }

    fn click(&mut self, selector: &str) -> Result<Result<bool, String>, String> {
        let target = {
            let inner = self.state.borrow();
            inner.dom.query_selector(inner.dom.document, selector)
        };
        let id = match target {
            Ok(Some(id)) => id,
            Ok(None) => return Ok(Ok(false)),
            Err(e) => return Ok(Err(format!("选择器无效：{e}"))),
        };
        self.state.borrow_mut().activation = Some(1);
        let func = self.entry.dispatch_click.clone();
        let outcome = self.call_entry(&func, &[JsValue::from(node_to_js(id))]);
        self.state.borrow_mut().activation = None;
        outcome?;
        self.settle_timers()?;
        Ok(Ok(true))
    }

    fn settle_timers(&mut self) -> Result<usize, String> {
        let (start_ms, max_ms, max_steps) = {
            let inner = self.state.borrow();
            (
                inner.virtual_now_ms,
                inner.config.settle_max_ms,
                inner.config.settle_max_steps,
            )
        };
        let deadline = start_ms.saturating_add(max_ms);
        let mut fired = 0usize;

        while fired < max_steps {
            if deadline_passed() {
                return Err("定时器结算超过墙钟上限，会话已作废".to_owned());
            }
            // 动态插入的外链脚本按「异步脚本」语义在下一个任务执行。
            let pending = self.state.borrow_mut().pending_external.pop_front();
            if let Some(script_id) = pending {
                self.execute_script_element(script_id)?;
                fired += 1;
                continue;
            }
            let next = {
                let mut inner = self.state.borrow_mut();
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
                    VIRTUAL_NOW_MS.with(|c| c.set(entry.fire_at_ms));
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

            let func = self.entry.invoke_timer.clone();
            self.call_entry(
                &func,
                &[JsValue::from(next.0 as f64), JsValue::from(next.1 as f64)],
            )?;
            fired += 1;
        }
        Ok(fired)
    }

    /// 执行一个（动态插入的外链）脚本元素；普通错误记录，致命错误上抛。
    fn execute_script_element(&mut self, id: NodeId) -> Result<(), String> {
        let source = script_source(&self.state.borrow(), id);
        match source {
            ScriptSource::Skip => Ok(()),
            ScriptSource::Error(msg) => {
                self.state.borrow_mut().errors.push(msg);
                Ok(())
            }
            ScriptSource::Code(code) => match self.eval_top_level(&code) {
                Ok(_) => Ok(()),
                Err(ExecError::Script(msg)) => {
                    self.state.borrow_mut().errors.push(msg);
                    Ok(())
                }
                Err(ExecError::Fatal(msg)) => Err(msg),
            },
        }
    }
}

enum ScriptSource {
    Skip,
    Error(String),
    Code(String),
}

/// 取 `<script>` 元素要执行的源码（类型不可执行则跳过，外链按沙箱规则读本地文件）。
fn script_source(inner: &HostInner, id: NodeId) -> ScriptSource {
    if !is_executable_script_type(inner.dom.attr(id, "type")) {
        return ScriptSource::Skip;
    }
    if let Some(src) = inner.dom.attr(id, "src") {
        return match load_local_script(&inner.config, src) {
            Ok(code) => ScriptSource::Code(code),
            Err(e) => ScriptSource::Error(e),
        };
    }
    let code = inner.dom.text_content(id);
    if code.trim().is_empty() {
        ScriptSource::Skip
    } else {
        ScriptSource::Code(code)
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

/// Windows 保留设备名（任意扩展名都指向设备）。
fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.len() == 4
        && stem.as_bytes()[3].is_ascii_digit())
}

/// 把 `<script src>` 解析为本地文件路径：先做纯字符串层面的校验与规范化（不触碰文件系统），
/// 拒绝任何协议、盘符、绝对路径、UNC、设备名与越出根目录的 `..`，之后才 canonicalize。
fn resolve_local_script(config: &ScriptConfig, src: &str) -> Result<PathBuf, String> {
    let trimmed = src.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("//")
        || lower.starts_with("\\\\")
        || ["http:", "https:", "ftp:", "ws:", "wss:"]
            .iter()
            .any(|p| lower.starts_with(p))
    {
        return Err(format!("沙箱拒绝联网加载外链脚本：{trimmed}"));
    }
    // 与浏览器一致，查询串与片段不属于文件路径。
    let path_part = trimmed.split(['?', '#']).next().unwrap_or("");
    if path_part.contains(':') {
        return Err(format!("沙箱拒绝带协议或盘符的脚本路径：{trimmed}"));
    }
    if path_part.starts_with('/') || path_part.starts_with('\\') {
        return Err(format!("沙箱拒绝绝对路径脚本：{trimmed}"));
    }
    let mut segments: Vec<&str> = Vec::new();
    for seg in path_part.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Err(format!("沙箱拒绝越界路径脚本：{trimmed}"));
                }
            }
            s if is_windows_device_name(s) || s.ends_with('.') || s.ends_with(' ') => {
                return Err(format!("沙箱拒绝非法脚本文件名：{trimmed}"));
            }
            s => segments.push(s),
        }
    }
    if segments.is_empty() {
        return Err(format!("脚本路径为空：{trimmed}"));
    }
    let Some(base_dir) = &config.base_dir else {
        return Err(format!("未配置本地脚本目录，拒绝加载外链脚本：{trimmed}"));
    };
    let root: &Path = config
        .allowed_script_root
        .as_deref()
        .unwrap_or(base_dir.as_path());
    let mut joined = base_dir.clone();
    joined.extend(&segments);
    // 词法层面先确认仍在根目录内，再访问文件系统。
    if !joined.starts_with(root) {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            joined.display(),
            root.display()
        ));
    }
    let canon = fs::canonicalize(&joined)
        .map_err(|e| format!("找不到本地脚本 {}：{e}", joined.display()))?;
    let canon_root =
        fs::canonicalize(root).map_err(|e| format!("脚本根目录无效 {}：{e}", root.display()))?;
    // 解析符号链接后再查一次。
    if !canon.starts_with(&canon_root) {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            canon.display(),
            canon_root.display()
        ));
    }
    Ok(canon)
}

fn load_local_script(config: &ScriptConfig, src: &str) -> Result<String, String> {
    let path = resolve_local_script(config, src)?;
    let meta =
        fs::metadata(&path).map_err(|e| format!("读取本地脚本 {} 失败：{e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("本地脚本不是普通文件：{}", path.display()));
    }
    if meta.len() > config.max_script_bytes {
        return Err(format!(
            "本地脚本 {} 超过大小上限 {} 字节",
            path.display(),
            config.max_script_bytes
        ));
    }
    fs::read_to_string(&path).map_err(|e| format!("读取本地脚本 {} 失败：{e}", path.display()))
}

/// 解析 `entry://` / `sound://` 链接：去掉首尾 C0 控制字符与空格、删除内部制表 / 换行
/// （与 URL 解析器一致），协议名大小写不敏感。
pub fn parse_host_href(href: &str) -> Option<HostAction> {
    let cleaned: String = href
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let (scheme, rest) = cleaned.split_once(':')?;
    let target = rest.strip_prefix("//")?;
    if scheme.eq_ignore_ascii_case("entry") {
        Some(HostAction::OpenEntry(target.to_owned()))
    } else if scheme.eq_ignore_ascii_case("sound") {
        Some(HostAction::PlaySound(target.to_owned()))
    } else {
        None
    }
}

/// 只在用户激活期间记录宿主动作，每次激活最多 1 个，总量受 `max_host_actions` 限制。
fn record_host_action(inner: &mut HostInner, href: &str) {
    let Some(action) = parse_host_href(href) else {
        return;
    };
    let Some(remaining) = inner.activation.as_mut() else {
        return;
    };
    if *remaining == 0 || inner.host_actions.len() >= inner.config.max_host_actions {
        return;
    }
    *remaining -= 1;
    inner.host_actions.push(action);
}

fn js_error_text(err: &JsError, ctx: &mut Context) -> String {
    match err.try_native(ctx) {
        Ok(native) => native.to_string(),
        Err(_) => err.to_string(),
    }
}

fn node_to_js(id: NodeId) -> i32 {
    i32::try_from(id).unwrap_or(i32::MAX)
}

fn dom_error_to_js(err: &DomError) -> JsValue {
    JsValue::from(js_string!(format!("{}:{err}", err.dom_exception_name())))
}

fn invalid_node(id: NodeId) -> JsError {
    JsNativeError::typ()
        .with_message(format!("节点 {id} 不存在"))
        .into()
}

/// 读取节点 ID 参数（只接受非负整数，范围校验在取到 DOM 后进行）。
fn arg_node(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<NodeId> {
    let n = args.get_or_undefined(idx).to_number(ctx)?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= f64::from(i32::MAX) {
        Ok(n as NodeId)
    } else {
        Err(JsNativeError::range().with_message("无效 NodeId").into())
    }
}

fn arg_str(args: &[JsValue], idx: usize, ctx: &mut Context) -> JsResult<String> {
    Ok(args
        .get_or_undefined(idx)
        .to_string(ctx)?
        .to_std_string_escaped())
}

fn opt_id_to_js(id: Option<NodeId>) -> JsValue {
    JsValue::from(id.map_or(-1, node_to_js))
}

fn json_value<T: Serialize>(v: &T, fallback: &str) -> JsValue {
    let json = serde_json::to_string(v).unwrap_or_else(|_| fallback.to_owned());
    JsValue::from(js_string!(json))
}

/// 求值垫片得到初始化函数，以 (globalThis, 私有原生桥, 选项) 调用，取回宿主入口。
fn install_shim(ctx: &mut Context, random_seed: u32) -> JsResult<HostEntry> {
    let bridge = build_native_bridge(ctx);
    let init = ctx.eval(Source::from_bytes(DOM_SHIM_JS.as_bytes()))?;
    let init = init
        .as_callable()
        .cloned()
        .ok_or_else(|| JsNativeError::typ().with_message("垫片未返回初始化函数"))?;
    let options = ObjectInitializer::new(ctx)
        .property(
            js_string!("randomSeed"),
            f64::from(random_seed),
            boa_engine::property::Attribute::all(),
        )
        .build();
    let global = ctx.global_object();
    let entry = init.call(
        &JsValue::undefined(),
        &[global.into(), bridge.into(), options.into()],
        ctx,
    )?;
    let entry = entry
        .as_object()
        .cloned()
        .ok_or_else(|| JsNativeError::typ().with_message("垫片未返回宿主入口"))?;
    let mut get_fn = |name: &str| -> JsResult<JsObject> {
        entry
            .get(js_string!(name), ctx)?
            .as_callable()
            .cloned()
            .ok_or_else(|| {
                JsNativeError::typ()
                    .with_message(format!("宿主入口缺少 {name}"))
                    .into()
            })
    };
    Ok(HostEntry {
        fire_dom_content_loaded: get_fn("fireDomContentLoaded")?,
        fire_load: get_fn("fireLoad")?,
        dispatch_click: get_fn("dispatchClick")?,
        invoke_timer: get_fn("invokeTimer")?,
    })
}

type NativeFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

fn build_native_bridge(ctx: &mut Context) -> JsObject {
    let functions: &[(&str, NativeFn, usize)] = &[
        ("getNodeInfoJson", native_get_node_info, 1),
        ("getSpecialNode", native_get_special_node, 2),
        ("createSubDocument", native_create_sub_document, 0),
        ("createElem", native_create_elem, 1),
        ("createText", native_create_text, 1),
        ("createComment", native_create_comment, 1),
        ("createFragment", native_create_fragment, 0),
        ("getAttr", native_get_attr, 2),
        ("setAttr", native_set_attr, 3),
        ("removeAttr", native_remove_attr, 2),
        ("hasAttr", native_has_attr, 2),
        ("getAttrsJson", native_get_attrs_json, 1),
        ("getText", native_get_text, 1),
        ("setText", native_set_text, 2),
        ("getInnerHtml", native_get_inner_html, 1),
        ("setInnerHtml", native_set_inner_html, 2),
        ("getOuterHtml", native_get_outer_html, 1),
        ("getParent", native_get_parent, 1),
        ("getSibling", native_get_sibling, 3),
        ("getChildNodesJson", native_get_child_nodes_json, 1),
        ("getChildrenJson", native_get_children_json, 1),
        ("appendChild", native_append_child, 2),
        ("insertBefore", native_insert_before, 3),
        ("removeChild", native_remove_child, 2),
        ("replaceChild", native_replace_child, 3),
        ("cloneNode", native_clone_node, 2),
        ("contains", native_contains, 2),
        ("isConnected", native_is_connected, 1),
        ("comparePos", native_compare_pos, 2),
        ("getById", native_get_by_id, 2),
        ("getByTagJson", native_get_by_tag_json, 2),
        ("getByClassJson", native_get_by_class_json, 2),
        ("queryOne", native_query_one, 2),
        ("queryAllJson", native_query_all_json, 2),
        ("matches", native_matches, 2),
        ("getComputedStyleJson", native_get_computed_style_json, 1),
        ("getRectJson", native_get_rect_json, 1),
        ("activateAnchor", native_activate_anchor, 1),
        ("navigate", native_navigate, 1),
        ("reportError", native_report_error, 1),
        ("scheduleTimer", native_schedule_timer, 2),
        ("cancelTimer", native_cancel_timer, 1),
    ];
    let mut init = ObjectInitializer::new(ctx);
    for &(name, f, len) in functions {
        init.function(NativeFunction::from_fn_ptr(f), js_string!(name), len);
    }
    init.build()
}

/// 读取型原生函数：校验节点后在只读 DOM 上计算结果。
fn read_node<R>(id: NodeId, f: impl FnOnce(&ScriptDom) -> R) -> JsResult<R> {
    with_inner(|inner| {
        inner.dom.check_id(id).map_err(|_| invalid_node(id))?;
        Ok(f(&inner.dom))
    })?
}

fn native_get_node_info(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| {
        let json = serde_json::json!({
            "nodeType": dom.nodes[id].kind.node_type(),
            "tag": dom.tag_name(id).unwrap_or(""),
        })
        .to_string();
        JsValue::from(js_string!(json))
    })
}

fn native_get_special_node(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let doc_id = arg_node(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    read_node(doc_id, |dom| opt_id_to_js(dom.special_node(doc_id, &name)))
}

/// 创建型原生函数：成功返回新节点 ID，失败返回 `"Name:message"` 由垫片抛 DOMException。
fn create_with(f: impl FnOnce(&mut ScriptDom) -> Result<NodeId, DomError>) -> JsResult<JsValue> {
    with_inner(|inner| match f(&mut inner.dom) {
        Ok(id) => JsValue::from(node_to_js(id)),
        Err(e) => dom_error_to_js(&e),
    })
}

fn native_create_sub_document(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    create_with(ScriptDom::create_sub_document)
}

fn native_create_elem(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let tag = arg_str(args, 0, ctx)?;
    create_with(|dom| dom.create_element(&tag))
}

fn native_create_text(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = arg_str(args, 0, ctx)?;
    create_with(|dom| dom.create_text(&text))
}

fn native_create_comment(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = arg_str(args, 0, ctx)?;
    create_with(|dom| dom.create_comment(&text))
}

fn native_create_fragment(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    create_with(ScriptDom::create_fragment)
}

fn native_get_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    read_node(id, |dom| match dom.attr(id, &name) {
        Some(v) => JsValue::from(js_string!(v)),
        None => JsValue::null(),
    })
}

fn native_set_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    let val = arg_str(args, 2, ctx)?;
    with_inner(|inner| {
        inner.dom.check_id(id).map_err(|_| invalid_node(id))?;
        inner.dom.set_attr(id, &name, &val);
        Ok(JsValue::undefined())
    })?
}

fn native_remove_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    with_inner(|inner| {
        inner.dom.check_id(id).map_err(|_| invalid_node(id))?;
        inner.dom.remove_attr(id, &name);
        Ok(JsValue::undefined())
    })?
}

fn native_has_attr(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let name = arg_str(args, 1, ctx)?;
    read_node(id, |dom| JsValue::from(dom.has_attr(id, &name)))
}

fn native_get_attrs_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| json_value(&dom.attrs_pairs(id), "[]"))
}

fn native_get_text(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| JsValue::from(js_string!(dom.text_content(id))))
}

fn native_set_text(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let val = arg_str(args, 1, ctx)?;
    with_inner(|inner| match inner.dom.set_text_content(id, &val) {
        Ok(()) => JsValue::undefined(),
        Err(e) => dom_error_to_js(&e),
    })
}

fn native_get_inner_html(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| JsValue::from(js_string!(dom.inner_html(id))))
}

fn native_set_inner_html(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let html = arg_str(args, 1, ctx)?;
    with_inner(|inner| match inner.dom.set_inner_html(id, &html) {
        Ok(inserted) => {
            // innerHTML 插入的脚本按规范永不执行（即使之后被移动）。
            for root in inserted {
                for s in inner.dom.script_elements_in(root) {
                    inner.started_scripts.insert(s);
                }
            }
            JsValue::undefined()
        }
        Err(e) => dom_error_to_js(&e),
    })
}

fn native_get_outer_html(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| JsValue::from(js_string!(dom.outer_html(id))))
}

fn native_get_parent(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| opt_id_to_js(dom.nodes[id].parent))
}

fn native_get_sibling(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let delta = args.get_or_undefined(1).to_i32(ctx)?;
    let elems_only = args.get_or_undefined(2).to_boolean();
    read_node(id, |dom| opt_id_to_js(dom.sibling(id, delta, elems_only)))
}

fn native_get_child_nodes_json(
    _: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| json_value(&dom.nodes[id].children, "[]"))
}

fn native_get_children_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| json_value(&dom.element_children(id), "[]"))
}

/// 插入类原生函数的公共尾部：变更成功后同步执行新连入文档的内联 `<script>`，
/// 外链脚本排入异步队列。返回值交给垫片（`undefined` 或 `"Name:message"`）。
fn finish_insertion(result: Result<Vec<NodeId>, DomError>, ctx: &mut Context) -> JsResult<JsValue> {
    let inserted = match result {
        Ok(v) => v,
        Err(e) => return Ok(dom_error_to_js(&e)),
    };
    let to_run = with_inner(|inner| {
        let mut out = Vec::new();
        for root in inserted {
            if !inner.dom.is_connected(root) {
                continue;
            }
            for s in inner.dom.script_elements_in(root) {
                if inner.started_scripts.insert(s) {
                    out.push(s);
                }
            }
        }
        out
    })?;
    for script_id in to_run {
        let source = with_inner(|inner| {
            // 前一个动态脚本可能已把它移出文档。
            if !inner.dom.is_connected(script_id) {
                return ScriptSource::Skip;
            }
            if inner.dom.attr(script_id, "src").is_some()
                && is_executable_script_type(inner.dom.attr(script_id, "type"))
            {
                inner.pending_external.push_back(script_id);
                return ScriptSource::Skip;
            }
            script_source(inner, script_id)
        })?;
        match source {
            ScriptSource::Skip => {}
            ScriptSource::Error(msg) => with_inner(|inner| inner.errors.push(msg))?,
            ScriptSource::Code(code) => {
                // 与浏览器一致：被插入脚本的异常只上报，不抛给执行插入的调用方；
                // 墙钟 / 预算类不可捕获错误继续上抛以终止整个调用。
                if let Err(e) = ctx.eval(Source::from_bytes(code.as_bytes())) {
                    if !e.is_catchable_by_script() {
                        return Err(e);
                    }
                    let msg = format!("JS 执行失败：{}", js_error_text(&e, ctx));
                    with_inner(|inner| inner.errors.push(msg))?;
                }
            }
        }
    }
    Ok(JsValue::undefined())
}

/// 判断错误能否被脚本 `catch`（运行时上限、指令预算耗尽不能）。
trait CatchableExt {
    fn is_catchable_by_script(&self) -> bool;
}

impl CatchableExt for JsError {
    fn is_catchable_by_script(&self) -> bool {
        self.as_native()
            .is_none_or(|n| !n.is_runtime_limit() && !n.is_no_instructions_remain())
    }
}

fn native_append_child(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_node(args, 0, ctx)?;
    let child = arg_node(args, 1, ctx)?;
    let result = with_inner(|inner| inner.dom.append_child(parent, child))?;
    finish_insertion(result, ctx)
}

fn native_insert_before(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_node(args, 0, ctx)?;
    let child = arg_node(args, 1, ctx)?;
    let ref_raw = args.get_or_undefined(2).to_number(ctx)?;
    let ref_child = if ref_raw < 0.0 {
        None
    } else {
        Some(arg_node(args, 2, ctx)?)
    };
    let result = with_inner(|inner| inner.dom.insert_before(parent, child, ref_child))?;
    finish_insertion(result, ctx)
}

fn native_remove_child(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_node(args, 0, ctx)?;
    let child = arg_node(args, 1, ctx)?;
    with_inner(|inner| match inner.dom.remove_child(parent, child) {
        Ok(_) => JsValue::undefined(),
        Err(e) => dom_error_to_js(&e),
    })
}

fn native_replace_child(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let parent = arg_node(args, 0, ctx)?;
    let new_c = arg_node(args, 1, ctx)?;
    let old_c = arg_node(args, 2, ctx)?;
    let result = with_inner(|inner| inner.dom.replace_child(parent, new_c, old_c))?;
    finish_insertion(result, ctx)
}

fn native_clone_node(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let deep = args.get_or_undefined(1).to_boolean();
    create_with(|dom| dom.clone_node(id, deep))
}

fn native_contains(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let a = arg_node(args, 0, ctx)?;
    let b = arg_node(args, 1, ctx)?;
    read_node(a, |dom| {
        JsValue::from(dom.check_id(b).is_ok() && dom.contains(a, b))
    })
}

fn native_is_connected(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| JsValue::from(dom.is_connected(id)))
}

fn native_compare_pos(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let a = arg_node(args, 0, ctx)?;
    let b = arg_node(args, 1, ctx)?;
    read_node(a, |dom| {
        if dom.check_id(b).is_err() {
            return JsValue::from(1);
        }
        JsValue::from(i32::from(dom.compare_document_position(a, b)))
    })
}

fn native_get_by_id(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node(args, 0, ctx)?;
    let target = arg_str(args, 1, ctx)?;
    read_node(root, |dom| {
        opt_id_to_js(dom.get_element_by_id(root, &target))
    })
}

fn native_get_by_tag_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node(args, 0, ctx)?;
    let tag = arg_str(args, 1, ctx)?;
    read_node(root, |dom| {
        json_value(&dom.get_elements_by_tag_name(root, &tag), "[]")
    })
}

fn native_get_by_class_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node(args, 0, ctx)?;
    let cls = arg_str(args, 1, ctx)?;
    read_node(root, |dom| {
        json_value(&dom.get_elements_by_class_name(root, &cls), "[]")
    })
}

fn native_query_one(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    read_node(root, |dom| dom.query_selector(root, &sel))?
        .map(opt_id_to_js)
        .map_err(|e| JsNativeError::syntax().with_message(e).into())
}

fn native_query_all_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let root = arg_node(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    read_node(root, |dom| dom.query_selector_all(root, &sel))?
        .map(|ids| json_value(&ids, "[]"))
        .map_err(|e| JsNativeError::syntax().with_message(e).into())
}

fn native_matches(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    let sel = arg_str(args, 1, ctx)?;
    read_node(id, |dom| {
        crate::selector::matches_selector_list(dom, id, &sel)
    })?
    .map(JsValue::from)
    .map_err(|e| JsNativeError::syntax().with_message(e).into())
}

fn native_get_computed_style_json(
    _: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| json_value(&dom.computed_style_map(id), "{}"))
}

fn native_get_rect_json(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    read_node(id, |dom| {
        // 若节点未挂树或自身/祖先 display: none 则返回全零框（对齐 jQuery `:visible` 判定）。
        let mut visible = dom.is_connected(id);
        let mut cur = Some(id);
        while visible {
            let Some(nid) = cur else { break };
            if dom.tag_name(nid).is_some() {
                let cs = dom.computed_style_map(nid);
                if cs.get("display").map(String::as_str) == Some("none") {
                    visible = false;
                    break;
                }
            }
            cur = dom.node(nid).and_then(|n| n.parent);
        }
        let (w, h) = if visible { (100.0, 20.0) } else { (0.0, 0.0) };
        let json = serde_json::json!({
            "x": 0.0, "y": 0.0, "top": 0.0, "left": 0.0,
            "width": w, "height": h, "right": w, "bottom": h
        })
        .to_string();
        JsValue::from(js_string!(json))
    })
}

/// 点击事件未被取消时的 `<a href>` 默认动作：沿祖先找最近的 `<a>`，在用户激活期间记录宿主动作。
fn native_activate_anchor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = arg_node(args, 0, ctx)?;
    with_inner(|inner| {
        inner.dom.check_id(id).map_err(|_| invalid_node(id))?;
        let mut cur = Some(id);
        while let Some(nid) = cur {
            match inner.dom.tag_name(nid) {
                Some("a") => {
                    if let Some(href) = inner.dom.attr(nid, "href").map(str::to_owned) {
                        record_host_action(inner, &href);
                    }
                    break;
                }
                Some(_) => cur = inner.dom.nodes[nid].parent,
                None => break,
            }
        }
        Ok(JsValue::undefined())
    })?
}

fn native_navigate(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let href = arg_str(args, 0, ctx)?;
    with_inner(|inner| record_host_action(inner, &href))?;
    Ok(JsValue::undefined())
}

fn native_report_error(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = arg_str(args, 0, ctx)?;
    with_inner(|inner| inner.errors.push(text))?;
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
    with_inner(|inner| {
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
        JsValue::from(id as f64)
    })
}

fn native_cancel_timer(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args.get_or_undefined(0).to_number(ctx)?;
    if id.is_finite() && id >= 1.0 {
        with_inner(|inner| inner.timers.remove(&(id as u64)))?;
    }
    Ok(JsValue::undefined())
}
