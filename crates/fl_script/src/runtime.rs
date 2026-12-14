//! 沙箱 QuickJS（`rquickjs`）运行时：独立工作线程、引擎内中断（墙钟 / 执行步预算）、
//! JS 堆与栈上限、零 `unsafe` 私有原生 DOM 桥、虚拟时钟与只在用户点击时生效的宿主协议拦截。
//!
//! 结构：[`ScriptSession`] 是宿主侧句柄，真正的 QuickJS `Runtime` / `Context` 与 DOM 住在会话专属的
//! 工作线程里，每次宿主调用通过通道发请求并按 [`ScriptConfig::call_time_limit`] 限时等待。
//!
//! 执行预算全部走 QuickJS 原生机制：
//! - `JS_SetInterruptHandler`：引擎在函数调用、循环回跳与正则回溯中定期回调，回调检查墙钟截止、
//!   宿主取消与会话执行步预算，超限时引擎抛出不可被 `catch` 的中断异常并正常展开；
//! - `JS_SetMemoryLimit`：JS 堆上限，超限抛 `InternalError: out of memory`；
//! - `JS_SetMaxStackSize`：JS 栈上限，深嵌套（解析器、`JSON`、`toString` 等）抛
//!   `RangeError: Maximum call stack size exceeded` 而不是让进程栈溢出。
//!
//! 墙钟超时或预算耗尽时会话作废。
//!
//! 不经过 JS 轮询点的长操作另行约束：
//! - Rust 原生桥：每次调用先查墙钟 / 取消；选择器匹配、HTML 解析、样式级联等长循环经
//!   [`crate::interrupt`] 定期询问同一检查，超时即中止并让会话作废；
//! - QuickJS C 内建里按 `length` 做纯 C 循环的数组 / 字符串方法由垫片包装（见 `dom_shim.js`
//!   「C 内建长循环防护」）。
//!
//! QuickJS 每扣满 1000 个轮询点调用一次中断回调（内置补丁把上游的 1 万降到 1000）。BigInt 运算的耗时随操作数长度超线性增长，
//! 内置的 `rquickjs-sys`（`third_party/rquickjs-sys`，见其 `PATCHES.md`）按代价折算轮询点
//! （64 次 limb 运算 = 1 点，大运算内部按块扣减），并把 BigInt 上限降到 64K 位，任意 BigInt
//! 运算从中断请求到返回的延迟有上界；与输入长度成正比的字符串 / 数字解析 / 正则编译 / 类型化
//! 数组复制等原生操作同样按处理量扣减，词法单元也是轮询点；URI 编解码、`String.raw`、展开等
//! 没有轮询点的 C 循环按块即时询问（`docs/script-engine.md` §4）。
//! 宿主侧仍保留「限时等待 + 丢弃工作线程」兜底：被丢弃的线程在下一个检查点因取消标志退出，
//! 同时存在的被丢弃线程数有上限（[`MAX_ABANDONED_WORKERS`]），名额经原子预占，达到时拒绝新建会话
//! （[`SessionError::Saturated`]，宿主按无脚本渲染降级，见 [`ScriptSession::try_new`]）。
//!
//! 墙钟上限可以关闭（[`ScriptConfig::enforce_call_time_limit`]）：此时会话只受确定性的执行步
//! 预算与宿主取消约束（Rust 侧长操作同样计入预算，见 [`crate::interrupt`]），同一输入在任何
//! 机器上得到同样的结果，供需要逐字节可复现的场景（对照、测试）使用。

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use rquickjs::allocator::RustAllocator;
use rquickjs::context::intrinsic;
use rquickjs::context::EvalOptions;
use rquickjs::function::Rest;
use rquickjs::{
    Coerced, Context, Ctx, Exception, FromJs, Function, Object, Persistent, Runtime, Value,
};
use serde::Serialize;

use crate::dom::{DomError, DomLimits, NodeHandle, NodeId, ScriptDom};
use crate::interrupt;
use crate::steps::Step;

// 以函数表达式求值，初始化函数的名字不会写入词典脚本的全局作用域。
const DOM_SHIM_JS: &str = concat!("(", include_str!("dom_shim.js"), "\n)");
const VIRTUAL_EPOCH_MS: u64 = 1_700_000_000_000;
/// QuickJS 每经过这么多个轮询点（函数调用、循环回跳、正则回溯步）调用一次中断回调
/// （`JS_INTERRUPT_COUNTER_INIT` / libregexp `INTERRUPT_COUNTER_INIT`，内置补丁 P8 从上游的 1 万
/// 降到 1000，必须与这两个 C 常量一致），执行步预算按此粒度扣减。内置补丁把 BigInt 运算等原生
/// 工作按代价折算成轮询点，计数器扣到 0 时同样回调一次，所以「一次回调 = 1000 执行步」的口径
/// 不变；单次计费超过一个间隔的只按一个间隔扣预算。回调本身只做几次 `Cell` 读写和一次读时钟，
/// 间隔降到 1000 后普通代码的开销仍在噪声内（`docs/script-engine.md` §4）。
const STEPS_PER_INTERRUPT_POLL: u64 = 1_000;
/// 宿主等待工作线程时在墙钟上限之外多给的宽限（让工作线程先在引擎内自行中断并报超时）。
const HOST_WAIT_GRACE: Duration = Duration::from_millis(200);

/// 进程内同时存在的「已被宿主丢弃、仍在运行」的工作线程上限；达到时 [`ScriptSession::new`]
/// 拒绝新建会话，避免失控脚本把 CPU 与内存堆积在后台线程里。
pub const MAX_ABANDONED_WORKERS: usize = 4;

/// 丢弃名额已满时，宿主等工作线程按取消标志自行退出的最长时间；退出了就不占名额。
const FULL_SLOTS_EXIT_WAIT: Duration = Duration::from_secs(1);

/// 当前已被丢弃、尚未退出的工作线程数。
static ABANDONED_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// 原子预占一个「被丢弃线程」名额（计数未达上限时加一）；名额已满返回 `false`。
/// 名额由工作线程退出时的 [`WorkerExitGuard`] 归还。
fn try_reserve_abandon_slot() -> bool {
    // 手写 CAS 循环：`fetch_update` 在新版 std 里已弃用（改名 `try_update`），而旧工具链还没有后者。
    let mut n = ABANDONED_WORKERS.load(Ordering::SeqCst);
    while n < MAX_ABANDONED_WORKERS {
        match ABANDONED_WORKERS.compare_exchange_weak(n, n + 1, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => return true,
            Err(current) => n = current,
        }
    }
    false
}

/// 等工作线程退出至多 `wait`：退出了就 join 并返回 `true`，否则放手（detach）返回 `false`。
fn wait_for_worker_exit(handle: thread::JoinHandle<()>, wait: Duration) -> bool {
    let start = Instant::now();
    while !handle.is_finished() {
        if start.elapsed() >= wait {
            return false;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let _ = handle.join();
    true
}

/// 当前进程里已被宿主丢弃（超时未应答）且仍在运行的脚本工作线程数。
pub fn abandoned_worker_count() -> usize {
    ABANDONED_WORKERS.load(Ordering::SeqCst)
}

const WORKER_RUNNING: u8 = 0;
const WORKER_ABANDONED: u8 = 1;
const WORKER_FINISHED: u8 = 2;

/// 工作线程生命周期的只读观察句柄（宿主诊断 / 测试用）。
#[derive(Debug, Clone)]
pub struct WorkerMonitor(Arc<AtomicU8>);

impl WorkerMonitor {
    /// 工作线程是否已经退出（`Runtime` / DOM 均已释放）。
    pub fn is_finished(&self) -> bool {
        self.0.load(Ordering::SeqCst) == WORKER_FINISHED
    }
}

/// 工作线程退出时（含 panic 展开）置「已结束」；若它此前被宿主丢弃，同时归还丢弃计数。
struct WorkerExitGuard(Arc<AtomicU8>);

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        if self.0.swap(WORKER_FINISHED, Ordering::SeqCst) == WORKER_ABANDONED {
            ABANDONED_WORKERS.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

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
    /// 设置后只按原始 src 精确匹配预加载脚本，不访问文件系统，也不回退到 base_dir。
    pub script_sources: Option<BTreeMap<String, String>>,
    /// 允许读取本地脚本的根目录上界（默认同 `base_dir`，防路径穿越）。
    pub allowed_script_root: Option<PathBuf>,
    /// 每次宿主调用（执行脚本、点击、结算定时器等）的墙钟上限；由 QuickJS 中断回调在引擎内执行，
    /// 超时后会话作废。只在 [`Self::enforce_call_time_limit`] 为 `true` 时生效。
    pub call_time_limit: Duration,
    /// 是否执行墙钟上限（默认 `true`）。墙钟是唯一与机器快慢有关的约束：同一脚本在慢机器 / 高负载
    /// 下可能超时作废，在快机器上跑完，结果因机器而异。设为 `false` 时会话只受确定性的
    /// [`Self::instruction_budget`]（JS 轮询点与 Rust 侧长循环共用）与宿主取消约束，宿主不限时
    /// 等待应答、也不会丢弃工作线程；结果只取决于输入。
    pub enforce_call_time_limit: bool,
    /// 整个会话生命周期内可执行的 QuickJS 执行步总数：引擎轮询中断的计数点（函数调用、循环回跳、
    /// 正则回溯步），同步 / 异步、回调内外都计数，按 1000 步粒度扣减；Rust 侧长操作（HTML 解析按
    /// 字节、选择器匹配与树遍历按迭代）按 1024 步粒度计入同一预算。耗尽后会话作废。
    pub instruction_budget: u64,
    /// JS 堆上限（字节，`JS_SetMemoryLimit`）；超限抛 `InternalError: out of memory`。
    pub memory_limit: usize,
    /// 原生栈兜底上限（字节，`JS_SetMaxStackSize`），须明显小于 `worker_stack_size`。
    ///
    /// 递归深度由确定性预算决定（`rquickjs-sys` PATCHES.md P13）：每层递归（JS 调用、解析器、
    /// JSON、正则、Proxy 等）按与平台无关的规范字节数计费，累计超过本值的 1/8 时抛 `RangeError`，
    /// 所以同一脚本在所有目标上于同一层抛错；按栈指针的检查只在某个构建的实际栈帧超过规范值
    /// 8 倍时才会先触发，作为兜底。
    pub max_stack_size: usize,
    /// DOM 存活节点总数上限（含解析出的初始文档；脚本创建节点超限时抛 `QuotaExceededError`）。
    /// 被 `textContent` / `innerHTML` 替换掉、脚本已无法触及的节点会回收。
    pub max_dom_nodes: usize,
    /// 脚本插入节点后允许的最大 DOM 嵌套深度。
    pub max_dom_depth: usize,
    /// DOM 中标签名、属性名与值、文本 / 注释数据的 UTF-8 字节总量上限（含初始文档；
    /// 超限抛 `QuotaExceededError`）。这部分内存在 Rust 侧，不受 `memory_limit` 约束。
    pub max_dom_string_bytes: usize,
    /// DOM 属性总条数上限（含初始文档；超限抛 `QuotaExceededError`）。
    pub max_dom_attributes: usize,
    /// 错误列表（[`ScriptReport::errors`] / [`ScriptSession::take_script_errors`]）最多保留的条数；
    /// 之后的错误只计数，读取时追加一条「另有 N 条被丢弃」。
    pub max_errors: usize,
    /// 错误列表的 UTF-8 字节总量上限；单条超出剩余额度时截断。读取（take）后额度恢复。
    pub max_error_bytes: usize,
    /// 待触发定时器（`setTimeout` / `setInterval` / `requestAnimationFrame`）个数上限；
    /// 超限时这些函数抛 `QuotaExceededError`。
    pub max_timers: usize,
    /// 单个宿主动作链接（`entry://` / `sound://`）的最大字节数，超过的链接不记录。
    pub max_host_action_bytes: usize,
    /// 单个本地脚本文件的最大字节数。
    pub max_script_bytes: u64,
    /// 宿主动作队列上限（每次用户点击最多产生 1 个宿主动作）。
    pub max_host_actions: usize,
    /// 工作线程栈大小（字节）。所有 DOM 遍历都是迭代的；JS 侧递归受 `max_stack_size` 约束，
    /// 余量留给原生桥与 HTML 解析的 Rust 栈帧。只是保留地址空间，按需提交。
    pub worker_stack_size: usize,
    /// 虚拟时钟单次结算最大推进毫秒数（用于 jQuery 动画等定时器收尾）。
    pub settle_max_ms: u64,
    /// 虚拟时钟单次结算最大触发回调次数。
    pub settle_max_steps: usize,
    /// 单次结算（以及 load 前那一轮）最多执行的动态外链脚本数。外链脚本不计入 `settle_max_steps`，
    /// 互相插入的脚本链靠它确定地截停（超出即记一条错误并停止本次结算），不依赖墙钟。
    pub settle_max_scripts: usize,
    /// `Math.random` 的固定种子（确定性）。
    pub random_seed: u32,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            base_dir: None,
            script_sources: None,
            allowed_script_root: None,
            call_time_limit: Duration::from_secs(2),
            enforce_call_time_limit: true,
            instruction_budget: 200_000_000,
            memory_limit: 64 * 1024 * 1024,
            max_stack_size: 32 * 1024 * 1024,
            max_dom_nodes: 200_000,
            max_dom_depth: 512,
            max_dom_string_bytes: 32 * 1024 * 1024,
            max_dom_attributes: 200_000,
            max_errors: 256,
            max_error_bytes: 1024 * 1024,
            max_timers: 10_000,
            max_host_action_bytes: 4096,
            max_script_bytes: 4 * 1024 * 1024,
            max_host_actions: 64,
            worker_stack_size: 48 * 1024 * 1024,
            settle_max_ms: 2_000,
            settle_max_steps: 256,
            settle_max_scripts: 256,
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

/// 新建会话失败的原因。宿主据此降级（`docs/script-engine.md` §4「降级策略」）：
/// 两种失败都按**无脚本**渲染原始 HTML（等同浏览器禁用 JavaScript），并把这次渲染标记为降级；
/// 区别只在于 [`Self::Saturated`] 是进程级的暂时状态，名额归还后新建会话自动恢复，不需要重启进程。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// 进程内被丢弃且仍在运行的工作线程达到 [`MAX_ABANDONED_WORKERS`]：本进程暂不运行新脚本。
    /// 被丢弃的线程退出时（下一个检查点看到取消标志）名额归还，[`scripts_available`] 随之恢复。
    Saturated {
        /// 拒绝时被丢弃且仍在运行的线程数。
        abandoned: usize,
    },
    /// 会话级失败：文档超出配额、初始化超时或耗尽预算、工作线程无法启动等。
    Failed(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Saturated { abandoned } => write!(
                f,
                "已有 {abandoned} 个被丢弃的脚本工作线程仍在运行（上限 {MAX_ABANDONED_WORKERS}），拒绝新建会话"
            ),
            Self::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<SessionError> for String {
    fn from(e: SessionError) -> Self {
        e.to_string()
    }
}

/// 当前进程能否新建脚本会话（被丢弃线程未达上限）。宿主可在排版前先查，名额已满时直接走无脚本渲染。
pub fn scripts_available() -> bool {
    abandoned_worker_count() < MAX_ABANDONED_WORKERS
}

/// 宿主等待工作线程应答：执行墙钟时按上限加宽限限时等待；不执行墙钟时一直等到应答或线程退出
/// （工作线程此时只受确定性的执行步预算约束，必然返回）。
fn wait_reply<T>(
    rx: &mpsc::Receiver<T>,
    limit: Option<Duration>,
) -> Result<T, mpsc::RecvTimeoutError> {
    match limit {
        Some(limit) => rx.recv_timeout(limit + HOST_WAIT_GRACE),
        None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
    }
}

/// 绑定单篇词典 HTML 文档的沙箱脚本执行会话（宿主侧句柄，可跨线程移动）。
pub struct ScriptSession {
    requests: Option<mpsc::Sender<Envelope>>,
    worker: Option<thread::JoinHandle<()>>,
    cancel: Arc<AtomicBool>,
    life: Arc<AtomicU8>,
    dead: Option<String>,
    /// 执行墙钟时的每次调用上限；`None` 表示不执行墙钟（不限时等待）。
    call_time_limit: Option<Duration>,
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
    /// 解析 HTML5 文档并在专属工作线程中初始化沙箱 QuickJS 运行时与 DOM 子集。
    ///
    /// 已被丢弃且仍在运行的工作线程达到 [`MAX_ABANDONED_WORKERS`] 时拒绝新建会话。
    /// 错误文本同 [`Self::try_new`]；需要区分降级原因的宿主用 `try_new`。
    pub fn new(html: &str, config: ScriptConfig) -> Result<Self, String> {
        Self::try_new(html, config).map_err(String::from)
    }

    /// 同 [`Self::new`]，失败时给出可供宿主选择降级方式的 [`SessionError`]。
    ///
    /// 名额已满返回 [`SessionError::Saturated`]（这里只是准入检查；名额在真正丢弃线程时原子预占，
    /// 见 [`Self::abandon`]，所以并发新建、并发超时都不会让计数越过上限）。
    pub fn try_new(html: &str, config: ScriptConfig) -> Result<Self, SessionError> {
        let abandoned = abandoned_worker_count();
        if abandoned >= MAX_ABANDONED_WORKERS {
            return Err(SessionError::Saturated { abandoned });
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let life = Arc::new(AtomicU8::new(WORKER_RUNNING));
        let worker_life = Arc::clone(&life);
        let (req_tx, req_rx) = mpsc::channel::<Envelope>();
        let (init_tx, init_rx) = mpsc::channel::<Result<(), String>>();
        let html_owned = html.to_owned();
        let worker_cancel = Arc::clone(&cancel);
        let worker_config = config.clone();
        let handle = thread::Builder::new()
            .name("fl_script-worker".to_owned())
            .stack_size(config.worker_stack_size)
            .spawn(move || {
                let _exit = WorkerExitGuard(worker_life);
                worker_main(html_owned, worker_config, worker_cancel, init_tx, req_rx);
            })
            .map_err(|e| SessionError::Failed(format!("无法启动脚本工作线程：{e}")))?;

        let mut session = Self {
            requests: Some(req_tx),
            worker: Some(handle),
            cancel,
            life,
            dead: None,
            call_time_limit: config
                .enforce_call_time_limit
                .then_some(config.call_time_limit),
        };
        match wait_reply(&init_rx, session.call_time_limit) {
            Ok(Ok(())) => Ok(session),
            Ok(Err(e)) => {
                session.dead = Some(e.clone());
                Err(SessionError::Failed(e))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let msg = session.abandon("初始化");
                Err(SessionError::Failed(msg))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                session.dead = Some("脚本工作线程异常退出".to_owned());
                Err(SessionError::Failed("脚本工作线程异常退出".to_owned()))
            }
        }
    }

    /// 按文档顺序执行所有 `<script>`（含本地沙箱 `<script src>`），随后派发
    /// `DOMContentLoaded`、`load` 并结算虚拟定时器。
    ///
    /// 单个脚本报错 / 找不到 `src` 不会中断后续脚本与生命周期事件，错误收集在返回的
    /// [`ScriptReport`] 里；只有会话级失败（超时、执行步预算耗尽）才返回 `Err`。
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

    /// 读取并验证加载后 DOM 里的交互声明。使用同一解析器计算预期步数和回放动作。
    pub fn step_count(&mut self) -> Result<usize, String> {
        match self.call(Request::StepCount)? {
            Reply::StepCount(result) => result,
            _ => Err("脚本工作线程返回了意外结果".to_owned()),
        }
    }

    /// 回放语料中声明的前 count 步。共享一次调用的预算，声明点击不能触发宿主协议。
    pub fn run_steps(&mut self, count: usize) -> Result<(), String> {
        match self.call(Request::Steps(count))? {
            Reply::Bool(result) => result.map(|_| ()),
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

    /// 会话是否已因超时 / 执行步预算耗尽 / 工作线程退出而作废。
    pub fn is_dead(&self) -> bool {
        self.dead.is_some()
    }

    /// 观察工作线程是否已退出（会话被丢弃 / 作废之后仍可查询）。
    pub fn worker_monitor(&self) -> WorkerMonitor {
        WorkerMonitor(Arc::clone(&self.life))
    }

    /// 会话至今已消耗的执行步（[`ScriptConfig::instruction_budget`] 减去剩余）。只取决于输入，
    /// 与机器快慢无关：宿主可据此观察脚本的开销，测试用它代替墙钟断言「工作量有界」。
    /// JS 侧按中断回调粒度（1000 步）结算，Rust 侧按 1024 步粒度结算。
    pub fn steps_used(&mut self) -> Result<u64, String> {
        match self.call(Request::StepsUsed)? {
            Reply::Steps(n) => Ok(n),
            _ => Err("脚本会话协议错误".to_owned()),
        }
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
        match wait_reply(&reply_rx, self.call_time_limit) {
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
    ///
    /// 丢弃前原子预占一个名额（[`try_reserve_abandon_slot`]）。名额已满时先等工作线程按取消标志
    /// 自行退出（至多 [`FULL_SLOTS_EXIT_WAIT`]；BigInt 等引擎内运算的中断延迟已有上界，正常情况
    /// 下毫秒级退出），退出了就不占名额；仍未退出（卡在不检查取消的路径里）才超额计入，此后
    /// [`Self::new`] 一直拒绝，直到计数回落。
    fn abandon(&mut self, what: &str) -> String {
        self.cancel.store(true, Ordering::Relaxed);
        self.requests.take();
        let handle = self.worker.take();
        let counted = if try_reserve_abandon_slot() {
            true
        } else if handle.is_some_and(|h| wait_for_worker_exit(h, FULL_SLOTS_EXIT_WAIT)) {
            false
        } else {
            ABANDONED_WORKERS.fetch_add(1, Ordering::SeqCst);
            true
        };
        // 线程仍在运行时计入「被丢弃」，它退出时（WorkerExitGuard）归还。先计数后标记，
        // 保证退出方看到「已丢弃」时计数已经加上；线程恰好已结束则撤销。
        if counted
            && self
                .life
                .compare_exchange(
                    WORKER_RUNNING,
                    WORKER_ABANDONED,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_err()
        {
            ABANDONED_WORKERS.fetch_sub(1, Ordering::SeqCst);
        }
        let msg = format!(
            "脚本{what}超过墙钟上限 {} ms，会话已作废",
            self.call_time_limit.map_or(0, |d| d.as_millis())
        );
        self.dead = Some(msg.clone());
        msg
    }
}

enum Request {
    Eval(String),
    RunDocumentScripts,
    Click(String),
    Steps(usize),
    StepCount,
    Settle,
    Serialize,
    Snapshot,
    HostActions {
        take: bool,
    },
    TakeErrors,
    StepsUsed,
    /// 测试用：工作线程按 [`Stall`] 卡住，模拟卡在原生路径里。
    #[cfg(test)]
    Stall(Stall),
}

/// 测试用的卡住方式。两种都只由事件（放行 / 取消标志）结束，不依赖睡眠时长，
/// 测试结果与机器快慢无关。
#[cfg(test)]
enum Stall {
    /// 不检查取消，直到测试经通道放行（或丢弃发送端）：模拟卡在不经过检查点的原生路径里。
    UntilReleased(mpsc::Receiver<()>),
    /// 只等宿主的取消标志：模拟在下一个检查点因取消而退出的线程。
    UntilCancelled,
}

enum Reply {
    Text(Result<String, String>),
    Report(ScriptReport),
    Bool(Result<bool, String>),
    Count(usize),
    StepCount(Result<usize, String>),
    Html(String),
    Dom(Box<ScriptDom>),
    Actions(Vec<HostAction>),
    Errors(Vec<String>),
    Steps(u64),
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
    /// `errors` 里文本的 UTF-8 字节总量（受 `max_error_bytes` 约束）。
    error_bytes: usize,
    /// 因 `max_errors` / `max_error_bytes` 被丢弃、尚未报告的错误条数。
    errors_dropped: usize,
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

impl HostInner {
    /// 记录一条错误：受条数与字节总量配额约束，超出剩余字节额度的截断，额度用完后只计数。
    fn push_error(&mut self, msg: String) {
        const TRUNCATED: &str = "…（已截断）";
        if self.errors.len() >= self.config.max_errors
            || self.error_bytes >= self.config.max_error_bytes
        {
            self.errors_dropped += 1;
            return;
        }
        let room = self.config.max_error_bytes - self.error_bytes;
        let msg = if msg.len() <= room {
            msg
        } else {
            let mut cut = room.saturating_sub(TRUNCATED.len());
            while !msg.is_char_boundary(cut) {
                cut -= 1;
            }
            let mut short = msg[..cut].to_owned();
            if short.len() + TRUNCATED.len() <= room {
                short.push_str(TRUNCATED);
            }
            short
        };
        self.error_bytes += msg.len();
        self.errors.push(msg);
    }

    /// 被丢弃错误的汇总行（有丢弃时）。
    fn dropped_note(dropped: usize) -> Option<String> {
        (dropped > 0).then(|| {
            format!("另有 {dropped} 条错误超出会话错误配额（max_errors / max_error_bytes）被丢弃")
        })
    }

    /// 清空并返回错误列表（含丢弃汇总），额度随之恢复。
    fn take_errors(&mut self) -> Vec<String> {
        let mut out = std::mem::take(&mut self.errors);
        out.extend(Self::dropped_note(std::mem::take(&mut self.errors_dropped)));
        self.error_bytes = 0;
        out
    }
}

/// 中断原因：一旦触发，中断回调此后一直返回 `true`，会话作废。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trip {
    Deadline,
    Budget,
    Cancelled,
}

impl Trip {
    fn message(self) -> String {
        match self {
            Trip::Deadline => "脚本执行超过墙钟上限，会话已作废".to_owned(),
            Trip::Budget => "脚本耗尽会话指令预算，会话已作废".to_owned(),
            Trip::Cancelled => "脚本会话已被宿主取消".to_owned(),
        }
    }
}

/// 执行预算守卫：由 QuickJS 中断回调与原生桥共同检查。
struct Guard {
    deadline: Cell<Option<Instant>>,
    cancel: Arc<AtomicBool>,
    steps_left: Cell<u64>,
    tripped: Cell<Option<Trip>>,
}

impl Guard {
    /// 中断回调：扣减执行步预算并检查墙钟 / 取消；返回 `true` 让引擎抛出不可捕获的中断异常。
    fn on_interrupt_poll(&self) -> bool {
        if self.tripped.get().is_some() {
            return true;
        }
        let left = self.steps_left.get();
        if left < STEPS_PER_INTERRUPT_POLL {
            self.steps_left.set(0);
            self.tripped.set(Some(Trip::Budget));
            return true;
        }
        self.steps_left.set(left - STEPS_PER_INTERRUPT_POLL);
        self.expired()
    }

    /// Rust 侧长操作的工作计入执行步预算（与 JS 轮询点共用同一预算，确定性）；预算不足时
    /// 记录原因并返回 `true`。
    fn charge_native(&self, steps: u64) -> bool {
        if self.tripped.get().is_some() {
            return true;
        }
        let left = self.steps_left.get();
        if left < steps {
            self.steps_left.set(0);
            self.tripped.set(Some(Trip::Budget));
            return true;
        }
        self.steps_left.set(left - steps);
        false
    }

    /// 检查墙钟截止与宿主取消（不扣预算）；超限时记录原因。
    fn expired(&self) -> bool {
        if self.tripped.get().is_some() {
            return true;
        }
        let trip = if self.cancel.load(Ordering::Relaxed) {
            Some(Trip::Cancelled)
        } else if self.deadline.get().is_some_and(|d| Instant::now() >= d) {
            Some(Trip::Deadline)
        } else {
            None
        };
        self.tripped.set(trip);
        trip.is_some()
    }
}

/// 工作线程内原生桥与 Rust 宿主共享的状态。
struct Shared {
    state: RefCell<HostInner>,
    guard: Rc<Guard>,
    /// 垫片交出的 `(message) => new DOMException(message, 'InvalidStateError')`，原生函数遇到
    /// 无效句柄时用它抛异常。`Worker` 析构时先清空：原生桥闭包持有 `Rc<Shared>`，不清空会与
    /// 这个 JS 函数成环，运行时释放时仍有存活对象。
    invalid_node_error: RefCell<Option<Persistent<Function<'static>>>>,
}

/// 宿主入口（由垫片闭包返回、Rust 持有引用，不在任何全局对象上）。
struct HostEntry {
    fire_dom_content_loaded: Persistent<Function<'static>>,
    fire_load: Persistent<Function<'static>>,
    dispatch_click: Persistent<Function<'static>>,
    dispatch_focus: Persistent<Function<'static>>,
    dispatch_details: Persistent<Function<'static>>,
    dispatch_value: Persistent<Function<'static>>,
    invoke_timer: Persistent<Function<'static>>,
    dispatch_script_event: Persistent<Function<'static>>,
}

/// 脚本执行失败的分类。
enum ExecError {
    /// 普通 JS 异常（含内存 / 栈上限异常）：记录后继续。
    Script(String),
    /// 墙钟超时 / 执行步预算耗尽 / 宿主取消：会话作废。
    Fatal(String),
}

/// 字段按声明顺序析构：持久化的 JS 引用必须先于 `Context` / `Runtime` 释放。
struct Worker {
    entry: HostEntry,
    context: Context,
    runtime: Runtime,
    shared: Rc<Shared>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // 先释放 Shared 里持有的 JS 函数，之后字段按声明顺序析构（入口、上下文、运行时）。
        self.shared.invalid_node_error.borrow_mut().take();
    }
}

/// 求值选项：全局代码、非严格模式（词典脚本按经典脚本执行）。
fn script_eval_options() -> EvalOptions {
    let mut options = EvalOptions::default();
    options.global = true;
    options.strict = false;
    options
}

fn worker_main(
    html: String,
    config: ScriptConfig,
    cancel: Arc<AtomicBool>,
    init_tx: mpsc::Sender<Result<(), String>>,
    requests: mpsc::Receiver<Envelope>,
) {
    let mut worker = match Worker::new(&html, config, cancel) {
        Ok(w) => w,
        Err(e) => {
            interrupt::install(None);
            let _ = init_tx.send(Err(e));
            return;
        }
    };
    worker.shared.guard.deadline.set(None);
    if init_tx.send(Ok(())).is_err() {
        return;
    }
    drop(html);

    while let Ok((request, reply)) = requests.recv() {
        let deadline = {
            let state = worker.shared.state.borrow();
            call_deadline(&state.config)
        };
        worker.shared.guard.deadline.set(deadline);
        let result = worker.handle(request);
        worker.shared.guard.deadline.set(None);
        let fatal = result.is_err();
        if reply.send(result).is_err() || fatal {
            break;
        }
    }
    interrupt::install(None);
}

/// 本次宿主调用的墙钟截止；不执行墙钟时为 `None`。
fn call_deadline(config: &ScriptConfig) -> Option<Instant> {
    config
        .enforce_call_time_limit
        .then(|| Instant::now() + config.call_time_limit)
}

impl Worker {
    fn new(html: &str, config: ScriptConfig, cancel: Arc<AtomicBool>) -> Result<Self, String> {
        let guard = Rc::new(Guard {
            deadline: Cell::new(call_deadline(&config)),
            cancel,
            steps_left: Cell::new(config.instruction_budget),
            tripped: Cell::new(None),
        });
        // Rust 侧长操作（HTML 解析、选择器匹配、样式级联）经此把工作量计入执行步预算，
        // 并询问墙钟截止 / 宿主取消。
        let check_guard = Rc::clone(&guard);
        interrupt::install(Some(Rc::new(move |steps| {
            check_guard.charge_native(steps) || check_guard.expired()
        })));

        let limits = DomLimits {
            max_nodes: config.max_dom_nodes,
            max_depth: config.max_dom_depth,
            max_string_bytes: config.max_dom_string_bytes,
            max_attributes: config.max_dom_attributes,
        };
        let mut dom = ScriptDom::parse_document_limited(html, &limits).map_err(|e| match e {
            DomError::Interrupted => guard.tripped.get().unwrap_or(Trip::Deadline).message(),
            other => format!("文档超出会话配额：{other}"),
        })?;
        // 文档节点（脚本经 `document` 持有）永不回收。
        let document = dom.document;
        dom.mark_exposed(document);
        // 解析器插入的脚本由 run_document_scripts 按序执行，先标记为已开始，避免被移动时重复执行。
        let started_scripts: HashSet<NodeId> =
            dom.script_elements_in(dom.document).into_iter().collect();

        let runtime = Runtime::new_with_alloc(RustAllocator)
            .map_err(|e| format!("创建 JS 运行时失败：{e}"))?;
        runtime.set_memory_limit(config.memory_limit);
        runtime.set_max_stack_size(config.max_stack_size);

        let random_seed = config.random_seed;
        let max_error_bytes = config.max_error_bytes;
        let shared = Rc::new(Shared {
            guard,
            invalid_node_error: RefCell::new(None),
            state: RefCell::new(HostInner {
                dom,
                config,
                host_actions: Vec::new(),
                errors: Vec::new(),
                error_bytes: 0,
                errors_dropped: 0,
                virtual_now_ms: VIRTUAL_EPOCH_MS,
                next_timer_id: 1,
                timers: BTreeMap::new(),
                started_scripts,
                pending_external: VecDeque::new(),
                activation: None,
            }),
        });
        let handler_shared = Rc::clone(&shared);
        runtime.set_interrupt_handler(Some(Box::new(move || {
            handler_shared.guard.on_interrupt_poll()
        })));

        // 不注册 `Performance`（`performance.now()` 读真实时钟，破坏确定性）；其余标准内建全开。
        let context = Context::custom::<(
            intrinsic::Date,
            intrinsic::Eval,
            intrinsic::RegExpCompiler,
            intrinsic::RegExp,
            intrinsic::Json,
            intrinsic::Proxy,
            intrinsic::MapSet,
            intrinsic::TypedArrays,
            intrinsic::Promise,
            intrinsic::BigInt,
            intrinsic::WeakRef,
        )>(&runtime)
        .map_err(|e| format!("创建 JS 上下文失败：{e}"))?;

        let entry = context
            .with(
                |ctx| match install_shim(&ctx, &shared, random_seed, max_error_bytes) {
                    Ok(entry) => Ok(entry),
                    Err(e) if e.is_exception() => {
                        let exc = ctx.catch();
                        Err(error_text(&ctx, exc))
                    }
                    Err(e) => Err(e.to_string()),
                },
            )
            .map_err(|detail| format!("初始化 DOM 子集垫片失败：{detail}"))?;
        Ok(Self {
            entry,
            context,
            runtime,
            shared,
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
            Request::Click(selector) => self
                .interact(&Step::Click { click: selector }, true)
                .map(Reply::Bool),
            Request::Steps(count) => self.run_steps(count).map(Reply::Bool),
            Request::StepCount => Ok(Reply::StepCount(
                crate::steps::read(&self.shared.state.borrow().dom).map(|steps| steps.len()),
            )),
            Request::Settle => self.settle_timers().map(Reply::Count),
            Request::Serialize => Ok(Reply::Html(
                self.shared.state.borrow().dom.serialize_document(),
            )),
            Request::Snapshot => Ok(Reply::Dom(Box::new(self.shared.state.borrow().dom.clone()))),
            Request::HostActions { take } => {
                let mut inner = self.shared.state.borrow_mut();
                Ok(Reply::Actions(if take {
                    std::mem::take(&mut inner.host_actions)
                } else {
                    inner.host_actions.clone()
                }))
            }
            Request::TakeErrors => Ok(Reply::Errors(self.shared.state.borrow_mut().take_errors())),
            Request::StepsUsed => {
                let budget = self.shared.state.borrow().config.instruction_budget;
                Ok(Reply::Steps(
                    budget.saturating_sub(self.shared.guard.steps_left.get()),
                ))
            }
            #[cfg(test)]
            Request::Stall(how) => {
                match how {
                    Stall::UntilReleased(release) => {
                        let _ = release.recv();
                    }
                    Stall::UntilCancelled => {
                        while !self.shared.guard.cancel.load(Ordering::Relaxed) {
                            thread::sleep(Duration::from_millis(1));
                        }
                    }
                }
                Ok(Reply::Count(0))
            }
        }
    }

    fn fatal(&self) -> Option<String> {
        self.shared.guard.tripped.get().map(Trip::message)
    }

    fn push_error(&self, msg: String) {
        self.shared.state.borrow_mut().push_error(msg);
    }

    /// 执行顶层脚本；中断（墙钟 / 预算 / 取消）由 QuickJS 在引擎内完成。
    fn eval_top_level(&mut self, code: &str) -> Result<String, ExecError> {
        let shared = Rc::clone(&self.shared);
        let outcome = self.context.with(|ctx| {
            match ctx.eval_with_options::<Value, _>(code, script_eval_options()) {
                Ok(value) => Ok(value_to_string(&ctx, value)),
                Err(e) => Err(classify(&ctx, &shared, e)),
            }
        });
        self.run_jobs()?;
        outcome
    }

    /// 执行排队的 Promise 任务；任务异常只上报，中断则会话作废。
    fn run_jobs(&mut self) -> Result<(), ExecError> {
        loop {
            if let Some(msg) = self.fatal() {
                return Err(ExecError::Fatal(msg));
            }
            match self.runtime.execute_pending_job() {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(job) => {
                    let text = job.0.with(|ctx| {
                        let exc = ctx.catch();
                        error_text(&ctx, exc)
                    });
                    if let Some(msg) = self.fatal() {
                        return Err(ExecError::Fatal(msg));
                    }
                    self.push_error(format!("JS 执行失败：{text}"));
                }
            }
        }
    }

    /// 调用宿主入口函数；普通错误记入错误列表，致命错误上抛。
    fn call_entry(
        &mut self,
        func: &Persistent<Function<'static>>,
        args: &[f64],
    ) -> Result<(), String> {
        self.call_entry_with_value(func, args, None)
    }

    fn call_entry_with_value(
        &mut self,
        func: &Persistent<Function<'static>>,
        args: &[f64],
        value: Option<&str>,
    ) -> Result<(), String> {
        let shared = Rc::clone(&self.shared);
        let outcome = self.context.with(|ctx| {
            let result = func.clone().restore(&ctx).and_then(|f| {
                let mut args: Vec<Value> = args
                    .iter()
                    .map(|&n| Value::new_number(ctx.clone(), n))
                    .collect();
                if let Some(value) = value {
                    args.push(js_string(&ctx, value)?);
                }
                f.call::<_, ()>((Rest(args),))
            });
            result.map_err(|e| classify(&ctx, &shared, e))
        });
        let outcome = match outcome {
            Ok(()) => Ok(()),
            Err(ExecError::Script(msg)) => {
                self.push_error(msg);
                Ok(())
            }
            Err(ExecError::Fatal(msg)) => Err(msg),
        };
        outcome?;
        match self.run_jobs() {
            Ok(()) => Ok(()),
            Err(ExecError::Fatal(msg)) => Err(msg),
            Err(ExecError::Script(msg)) => {
                self.push_error(msg);
                Ok(())
            }
        }
    }

    fn run_document_scripts(&mut self) -> Result<ScriptReport, String> {
        let (errors_before, dropped_before) = {
            let inner = self.shared.state.borrow();
            (inner.errors.len(), inner.errors_dropped)
        };
        let scripts = {
            let inner = self.shared.state.borrow();
            inner.dom.script_elements_in(inner.dom.document)
        };
        for id in scripts {
            let source = {
                let inner = self.shared.state.borrow();
                // 被前面的脚本移出文档的脚本不再执行。
                if !inner.dom.is_connected(id) {
                    continue;
                }
                script_source(&inner, id)
            };
            self.run_source(source)?;
        }

        let dcl = self.entry.fire_dom_content_loaded.clone();
        self.call_entry(&dcl, &[])?;
        // 与 Chromium 一致（实测 chrome-headless-shell 160：解析期间与 DOMContentLoaded 里动态插入的
        // 外链脚本都在 DOMContentLoaded 之后、load 之前执行，它们推迟 load 事件）。
        self.run_pending_external()?;
        let load = self.entry.fire_load.clone();
        self.call_entry(&load, &[])?;
        self.settle_timers()?;
        let mut errors = {
            let inner = self.shared.state.borrow();
            inner.errors[errors_before.min(inner.errors.len())..].to_vec()
        };
        let dropped = self.shared.state.borrow().errors_dropped;
        errors.extend(HostInner::dropped_note(
            dropped.saturating_sub(dropped_before),
        ));
        Ok(ScriptReport { errors })
    }

    /// 执行一段脚本源码；普通错误记录，致命错误上抛。
    fn run_source(&mut self, source: ScriptSource) -> Result<(), String> {
        match source {
            ScriptSource::Skip => Ok(()),
            ScriptSource::Error(msg) => {
                self.push_error(msg);
                Ok(())
            }
            ScriptSource::Code(code) => match self.eval_top_level(&code) {
                Ok(_) => Ok(()),
                Err(ExecError::Script(msg)) => {
                    self.push_error(msg);
                    Ok(())
                }
                Err(ExecError::Fatal(msg)) => Err(msg),
            },
        }
    }

    fn run_steps(&mut self, count: usize) -> Result<Result<bool, String>, String> {
        let steps = match crate::steps::read(&self.shared.state.borrow().dom) {
            Ok(steps) => steps,
            Err(e) => return Ok(Err(e)),
        };
        if count > steps.len() {
            return Ok(Err(format!("请求第 {count} 步，只有 {} 步", steps.len())));
        }
        for (i, step) in steps.iter().take(count).enumerate() {
            let before = {
                let inner = self.shared.state.borrow();
                (inner.errors.len(), inner.errors_dropped)
            };
            match self.interact(step, false)? {
                Ok(true) => {}
                Ok(false) => return Ok(Err(format!("第 {} 步未匹配元素", i + 1))),
                Err(e) => return Ok(Err(format!("第 {} 步失败：{e}", i + 1))),
            }
            let inner = self.shared.state.borrow();
            if before != (inner.errors.len(), inner.errors_dropped) {
                return Ok(Err(format!("第 {} 步脚本异常", i + 1)));
            }
        }
        Ok(Ok(true))
    }

    fn interact(&mut self, step: &Step, user_click: bool) -> Result<Result<bool, String>, String> {
        // 选择器和元素类型由宿主持有的 DOM 判断，脚本无法通过改写全局查询方法绕过校验。
        let (id, func, value) = {
            let inner = self.shared.state.borrow();
            let id = match inner
                .dom
                .query_selector(inner.dom.document, step.selector())
            {
                Ok(Some(id)) => id,
                Ok(None) => return Ok(Ok(false)),
                Err(e) => return Ok(Err(format!("选择器无效：{e}"))),
            };
            let tag = inner.dom.tag_name(id);
            match step {
                Step::Click { .. } => (id, self.entry.dispatch_click.clone(), None),
                Step::Focus { .. } => (id, self.entry.dispatch_focus.clone(), None),
                Step::Details { .. } if tag == Some("details") => {
                    (id, self.entry.dispatch_details.clone(), None)
                }
                Step::SetValue { value, .. }
                    if matches!(tag, Some("input" | "textarea" | "select")) =>
                {
                    (id, self.entry.dispatch_value.clone(), Some(value.as_str()))
                }
                _ => return Ok(Err("交互元素类型不符".into())),
            }
        };
        let handle = {
            let mut inner = self.shared.state.borrow_mut();
            if user_click {
                inner.activation = Some(1);
            }
            inner.dom.handle_of(id)
        };
        let outcome = self.call_entry_with_value(&func, &[handle as f64], value);
        self.shared.state.borrow_mut().activation = None;
        outcome?;
        self.settle_timers()?;
        Ok(Ok(true))
    }

    /// 按插入顺序执行已排队的动态外链脚本（执行中再插入的也排在后面一并执行）。
    /// 超过 `settle_max_scripts` 个即记一条错误、停止执行余下的脚本（留在队列里）。
    fn run_pending_external(&mut self) -> Result<(), String> {
        let max_scripts = self.shared.state.borrow().config.settle_max_scripts;
        let mut ran = 0usize;
        loop {
            if self.shared.guard.expired() {
                return Err(self.fatal().unwrap_or_else(|| Trip::Deadline.message()));
            }
            let pending = self.shared.state.borrow_mut().pending_external.pop_front();
            let Some(script_id) = pending else {
                return Ok(());
            };
            if ran >= max_scripts {
                let mut inner = self.shared.state.borrow_mut();
                inner.pending_external.push_front(script_id);
                inner.push_error(format!("一次结算执行的动态外链脚本超过上限 {max_scripts}"));
                return Ok(());
            }
            self.run_external(script_id)?;
            ran += 1;
        }
    }

    /// 执行一个动态外链脚本，然后与浏览器一样在该元素上派发 `load`（取到源码）或 `error`（取不到）。
    /// 脚本本身抛异常仍算加载成功（浏览器同样派发 load）。
    fn run_external(&mut self, script_id: NodeId) -> Result<(), String> {
        let (source, handle) = {
            let inner = self.shared.state.borrow();
            (
                script_source(&inner, script_id),
                inner.dom.handle_of(script_id),
            )
        };
        let loaded = !matches!(source, ScriptSource::Error(_));
        self.run_source(source)?;
        let func = self.entry.dispatch_script_event.clone();
        self.call_entry(&func, &[handle as f64, if loaded { 1.0 } else { 0.0 }])
    }

    fn settle_timers(&mut self) -> Result<usize, String> {
        let (start_ms, max_ms, max_steps) = {
            let inner = self.shared.state.borrow();
            (
                inner.virtual_now_ms,
                inner.config.settle_max_ms,
                inner.config.settle_max_steps,
            )
        };
        let deadline = start_ms.saturating_add(max_ms);
        let max_scripts = self.shared.state.borrow().config.settle_max_scripts;
        let mut fired = 0usize;
        let mut scripts = 0usize;

        loop {
            if self.shared.guard.expired() {
                return Err(self.fatal().unwrap_or_else(|| Trip::Deadline.message()));
            }
            // 动态插入的外链脚本按「异步脚本」语义在下一个任务执行，先于推进虚拟时钟。
            // 与浏览器一致：脚本加载执行不是定时器回调，不计入 settle_max_steps，达到上限后也照常执行
            // （浏览器不会因为定时器多而不执行已插入的脚本）。互相插入的脚本链由 settle_max_scripts
            // 确定地截停：超出即记错误并结束本次结算。
            let pending = self.shared.state.borrow_mut().pending_external.pop_front();
            if let Some(script_id) = pending {
                if scripts >= max_scripts {
                    let mut inner = self.shared.state.borrow_mut();
                    inner.pending_external.push_front(script_id);
                    inner.push_error(format!("一次结算执行的动态外链脚本超过上限 {max_scripts}"));
                    break;
                }
                self.run_external(script_id)?;
                scripts += 1;
                continue;
            }
            if fired >= max_steps {
                break;
            }
            let next = {
                let mut inner = self.shared.state.borrow_mut();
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
                id
            };

            let func = self.entry.invoke_timer.clone();
            self.call_entry(&func, &[next as f64])?;
            fired += 1;
        }
        Ok(fired)
    }
}

/// 把执行失败分类：守卫已触发即致命；否则取出挂起的 JS 异常转成文本。
fn classify<'js>(ctx: &Ctx<'js>, shared: &Shared, err: rquickjs::Error) -> ExecError {
    let pending = if err.is_exception() {
        Some(ctx.catch())
    } else {
        None
    };
    if let Some(trip) = shared.guard.tripped.get() {
        return ExecError::Fatal(trip.message());
    }
    let text = match pending {
        Some(exc) => error_text(ctx, exc),
        None => err.to_string(),
    };
    ExecError::Script(format!("JS 执行失败：{text}"))
}

/// 异常值转文本：`String(e)`（Error 为 "Name: message"），带调用栈时附在后面。
fn error_text<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> String {
    let stack = match value.as_object().map(|o| o.get::<_, Value>("stack")) {
        Some(Ok(v)) => v
            .as_string()
            .and_then(|s| s.to_string().ok())
            .unwrap_or_default(),
        Some(Err(e)) => {
            if e.is_exception() {
                let _ = ctx.catch();
            }
            String::new()
        }
        None => String::new(),
    };
    let head = match Coerced::<String>::from_js(ctx, value) {
        Ok(s) => s.0,
        Err(_) => {
            let _ = ctx.catch();
            "<无法转成字符串的异常>".to_owned()
        }
    };
    if stack.trim().is_empty() {
        head
    } else {
        format!("{head}\n{}", stack.trim_end())
    }
}

/// 求值结果转成字符串（JS `ToString` 语义），转换失败返回空串。
fn value_to_string<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> String {
    match Coerced::<String>::from_js(ctx, value) {
        Ok(s) => s.0,
        Err(_) => {
            let _ = ctx.catch();
            String::new()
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
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// 本地脚本的位置：规范化后的根目录，加上根目录以下逐段的路径（最后一段是脚本文件）。
#[derive(Debug)]
struct ConfinedPath {
    root: PathBuf,
    components: Vec<std::ffi::OsString>,
}

impl ConfinedPath {
    fn full(&self) -> PathBuf {
        let mut p = self.root.clone();
        p.extend(&self.components);
        p
    }
}

/// 把 `<script src>` 解析为根目录内的逐段路径：先做纯字符串层面的校验与规范化（不触碰文件系统），
/// 拒绝任何协议、盘符、绝对路径、UNC、设备名与越出根目录的 `..`，之后才规范化宿主给的根目录与
/// 脚本目录。文件本身不在这里检查：先打开、再校验打开的句柄（[`open_confined`]）。
fn resolve_local_script(config: &ScriptConfig, src: &str) -> Result<ConfinedPath, String> {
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
    // 根目录与脚本目录由宿主给出（不受词典内容控制），规范化后得到脚本目录在根目录下的相对位置；
    // 词典给出的各段（segments）不经 canonicalize，逐段由 open_confined 校验。
    let canon_root =
        fs::canonicalize(root).map_err(|e| format!("脚本根目录无效 {}：{e}", root.display()))?;
    let canon_base = fs::canonicalize(base_dir)
        .map_err(|e| format!("脚本目录无效 {}：{e}", base_dir.display()))?;
    let Ok(base_rel) = canon_base.strip_prefix(&canon_root) else {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            canon_base.display(),
            canon_root.display()
        ));
    };
    let mut components: Vec<std::ffi::OsString> = Vec::new();
    for c in base_rel.components() {
        match c {
            std::path::Component::Normal(name) => components.push(name.to_owned()),
            _ => return Err(format!("脚本目录无效：{}", canon_base.display())),
        }
    }
    components.extend(segments.iter().map(std::ffi::OsString::from));
    Ok(ConfinedPath {
        root: canon_root,
        components,
    })
}

/// 先打开、再校验打开的句柄（issue #70 TOCTOU）：校验的对象就是之后读取的那个文件，
/// 「校验路径」与「读取文件」之间不存在可以把路径换成指向根目录外的窗口。
///
/// 两个平台的行为相同：根目录以下的任何一段是符号链接 / 重解析点（Windows 的目录联接等）都拒绝，
/// 同一份词典在各平台加载到同一组脚本。机制不同：
/// - Windows：从根目录起逐段打开并持有句柄（不共享删除权限，这些目录在持有期间不能被改名、删除
///   或替换），每段以「不跟随重解析点」打开并检查属性，最后同样方式打开文件本身。整条路径在打开
///   文件时被钉住，打开到的必然是根目录内的那个文件；
/// - Unix：逐段拒绝符号链接后打开文件，再把打开的句柄与「此刻根目录内该路径」上的文件比对
///   （设备号 + inode）：两次之间路径被换过就对不上，拒绝。
#[cfg(windows)]
fn open_confined(path: &ConfinedPath) -> Result<fs::File, String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    // 不共享删除权限：持有期间别人不能改名 / 删除 / 替换这一段。目录要带 BACKUP_SEMANTICS 才能打开。
    let open = |p: &Path, dir: bool| -> std::io::Result<fs::File> {
        let mut options = fs::OpenOptions::new();
        if dir {
            options
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        } else {
            options
                .read(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        options
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(p)
    };
    let full = path.full();
    let fail = |e: std::io::Error| format!("找不到本地脚本 {}：{e}", full.display());
    let Some((file_name, dirs)) = path.components.split_last() else {
        return Err(format!("脚本路径为空：{}", full.display()));
    };
    // 不跟随重解析点打开后，这一段本身是链接 / 联接时属性里带 REPARSE_POINT。
    let reject_reparse = |handle: &fs::File, at: &Path| -> Result<fs::Metadata, String> {
        let meta = handle.metadata().map_err(fail)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!(
                "沙箱拒绝经符号链接 / 重解析点的脚本路径：{}",
                at.display()
            ));
        }
        Ok(meta)
    };
    let mut prefix = path.root.clone();
    let mut pinned = vec![open(&prefix, true).map_err(fail)?];
    for name in dirs {
        prefix.push(name);
        let handle = open(&prefix, true).map_err(fail)?;
        if !reject_reparse(&handle, &prefix)?.is_dir() {
            return Err(format!("本地脚本路径不是目录：{}", prefix.display()));
        }
        pinned.push(handle);
    }
    prefix.push(file_name);
    let file = open(&prefix, false).map_err(fail)?;
    reject_reparse(&file, &prefix)?;
    // 已拿到文件句柄，之后只从句柄读取；路径上的钉子到此放开。
    drop(pinned);
    Ok(file)
}

#[cfg(not(windows))]
fn open_confined(path: &ConfinedPath) -> Result<fs::File, String> {
    let full = path.full();
    let fail = |e: std::io::Error| format!("找不到本地脚本 {}：{e}", full.display());
    let mut prefix = path.root.clone();
    for name in &path.components {
        prefix.push(name);
        if fs::symlink_metadata(&prefix)
            .map_err(fail)?
            .file_type()
            .is_symlink()
        {
            return Err(format!(
                "沙箱拒绝经符号链接 / 重解析点的脚本路径：{}",
                prefix.display()
            ));
        }
    }
    let file = fs::File::open(&full).map_err(fail)?;
    verify_opened(&file, path, &full)?;
    Ok(file)
}

/// 打开之后的校验：句柄指向的文件必须就是此刻根目录内该路径上的文件。
#[cfg(unix)]
fn verify_opened(file: &fs::File, path: &ConfinedPath, full: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let replaced = || format!("沙箱拒绝在校验期间被替换的脚本路径：{}", full.display());
    let canon = fs::canonicalize(full).map_err(|_| replaced())?;
    if !canon.starts_with(&path.root) {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            canon.display(),
            path.root.display()
        ));
    }
    let opened = file.metadata().map_err(|_| replaced())?;
    let at_path = fs::metadata(&canon).map_err(|_| replaced())?;
    if opened.dev() != at_path.dev() || opened.ino() != at_path.ino() {
        return Err(replaced());
    }
    Ok(())
}

/// 既非 Unix 也非 Windows 的目标（本仓库不构建）：标准库给不出文件身份，只能先校验路径后读取，
/// 保留 TOCTOU 窗口。
#[cfg(not(any(unix, windows)))]
fn verify_opened(_: &fs::File, path: &ConfinedPath, full: &Path) -> Result<(), String> {
    let canon =
        fs::canonicalize(full).map_err(|e| format!("找不到本地脚本 {}：{e}", full.display()))?;
    if !canon.starts_with(&path.root) {
        return Err(format!(
            "沙箱拒绝越界路径脚本：{} 不在 {} 内",
            canon.display(),
            path.root.display()
        ));
    }
    Ok(())
}

fn load_local_script(config: &ScriptConfig, src: &str) -> Result<String, String> {
    if let Some(sources) = &config.script_sources {
        let code = sources.get(src).ok_or("脚本未登记在离线资源表中")?;
        if code.len() as u64 > config.max_script_bytes {
            return Err("离线脚本超过大小上限".into());
        }
        return Ok(code.clone());
    }
    let confined = resolve_local_script(config, src)?;
    let path = confined.full();
    // 先打开、再校验句柄；类型与大小也从同一个句柄读，不再经路径二次查询。
    let file = open_confined(&confined)?;
    let meta = file
        .metadata()
        .map_err(|e| format!("读取本地脚本 {} 失败：{e}", path.display()))?;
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
    // 文件可能在 metadata 与读取之间增长，实际读取也要受限。
    use std::io::Read;
    let mut code = String::new();
    file.take(config.max_script_bytes.saturating_add(1))
        .read_to_string(&mut code)
        .map_err(|e| format!("读取本地脚本 {} 失败：{e}", path.display()))?;
    if code.len() as u64 > config.max_script_bytes {
        return Err("本地脚本超过大小上限".into());
    }
    Ok(code)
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
    if href.len() > inner.config.max_host_action_bytes {
        return;
    }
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

/// JS 数值能精确表示的最大整数（2^53 - 1）；节点句柄不会超过它。
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

type JsResult<T> = rquickjs::Result<T>;

fn js_string<'js>(ctx: &Ctx<'js>, s: &str) -> JsResult<Value<'js>> {
    rquickjs::String::from_str(ctx.clone(), s).map(rquickjs::String::into_value)
}

fn dom_error_to_js<'js>(ctx: &Ctx<'js>, err: &DomError) -> JsResult<Value<'js>> {
    js_string(ctx, &format!("{}:{err}", err.dom_exception_name()))
}

/// 节点句柄转 JS 数值（不超过 2^53，精确表示）。
fn handle_value<'js>(ctx: &Ctx<'js>, handle: NodeHandle) -> Value<'js> {
    Value::new_number(ctx.clone(), handle as f64)
}

/// 可空节点句柄：`None` 为 -1（垫片据此返回 `null`）。
fn opt_handle_value<'js>(ctx: &Ctx<'js>, handle: Option<NodeHandle>) -> Value<'js> {
    handle.map_or_else(|| Value::new_int(ctx.clone(), -1), |h| handle_value(ctx, h))
}

/// 一组节点 ID 的当前句柄（交给垫片的 JSON 列表）。
fn handles_of(dom: &ScriptDom, ids: &[NodeId]) -> Vec<NodeHandle> {
    ids.iter().map(|&id| dom.handle_of(id)).collect()
}

fn json_value<'js, T: Serialize>(ctx: &Ctx<'js>, v: &T, fallback: &str) -> JsResult<Value<'js>> {
    let json = serde_json::to_string(v).unwrap_or_else(|_| fallback.to_owned());
    js_string(ctx, &json)
}

fn arg<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> Value<'js> {
    args.get(idx)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn arg_num<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<f64> {
    Coerced::<f64>::from_js(ctx, arg(ctx, args, idx)).map(|c| c.0)
}

fn arg_i32<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<i32> {
    Coerced::<i32>::from_js(ctx, arg(ctx, args, idx)).map(|c| c.0)
}

fn arg_bool<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<bool> {
    Coerced::<bool>::from_js(ctx, arg(ctx, args, idx)).map(|c| c.0)
}

fn arg_str<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<String> {
    Coerced::<String>::from_js(ctx, arg(ctx, args, idx)).map(|c| c.0)
}

/// 读取节点句柄参数（只接受不超过 2^53 - 1 的非负整数；是否指向存活节点在取到 DOM 后
/// 由 [`ScriptDom::resolve`] 校验）。
fn arg_node<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], idx: usize) -> JsResult<NodeHandle> {
    let n = arg_num(ctx, args, idx)?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= MAX_SAFE_INTEGER {
        Ok(n as NodeHandle)
    } else {
        Err(Exception::throw_range(ctx, "无效节点句柄"))
    }
}

/// 在宿主状态上执行闭包：先检查墙钟 / 取消，再以 `try_borrow_mut` 取状态（重入时报错而非 panic）。
/// 闭包里的长循环经 [`crate::interrupt`] 询问同一检查，被中断时结果作废、这里同样抛错。
/// 超时后这里抛出的错误即使被脚本捕获，引擎也会在下一个轮询点再次中断。
fn with_inner<'js, R>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    f: impl FnOnce(&mut HostInner) -> R,
) -> JsResult<R> {
    if shared.guard.expired() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    let result = {
        let mut guard = shared
            .state
            .try_borrow_mut()
            .map_err(|_| Exception::throw_message(ctx, "宿主状态重入"))?;
        f(&mut guard)
    };
    if shared.guard.tripped.get().is_some() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    Ok(result)
}

/// 句柄无效（伪造、越界、节点已回收或代际不符）时抛出的异常：垫片的
/// `DOMException('…', 'InvalidStateError')`；垫片尚未交出构造函数时退回 `TypeError`。
fn invalid_node_error<'js>(ctx: &Ctx<'js>, shared: &Shared, handle: NodeHandle) -> rquickjs::Error {
    let msg = format!("节点句柄 {handle} 无效（伪造、越界或节点已被回收）");
    let factory = shared.invalid_node_error.borrow().clone();
    if let Some(factory) = factory {
        return match factory
            .restore(ctx)
            .and_then(|f| f.call::<_, Value>((msg.as_str(),)))
        {
            Ok(exception) => ctx.throw(exception),
            // 构造途中被中断等：原样上抛。
            Err(e) => e,
        };
    }
    Exception::throw_type(ctx, &msg)
}

/// 解析一组句柄后在宿主状态上执行闭包；任一句柄无效时抛 [`invalid_node_error`]，闭包不执行。
fn with_nodes<'js, const N: usize, R>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    handles: [NodeHandle; N],
    f: impl FnOnce(&mut HostInner, [NodeId; N]) -> R,
) -> JsResult<R> {
    let result = with_inner(ctx, shared, |inner| {
        let mut ids = [0; N];
        for (slot, &h) in ids.iter_mut().zip(handles.iter()) {
            *slot = inner.dom.resolve(h).map_err(|_| h)?;
        }
        Ok(f(inner, ids))
    })?;
    result.map_err(|bad| invalid_node_error(ctx, shared, bad))
}

/// 单个句柄的 [`with_nodes`]。
fn with_node<'js, R>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    handle: NodeHandle,
    f: impl FnOnce(&mut HostInner, NodeId) -> R,
) -> JsResult<R> {
    with_nodes(ctx, shared, [handle], |inner, [id]| f(inner, id))
}

/// 读取型原生函数：解析句柄后在只读 DOM 上计算结果（纯 Rust 数据，JS 值在借用结束后再创建）。
fn read_node<'js, R>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    handle: NodeHandle,
    f: impl FnOnce(&ScriptDom, NodeId) -> R,
) -> JsResult<R> {
    with_node(ctx, shared, handle, |inner, id| f(&inner.dom, id))
}

/// 创建型原生函数：成功返回新节点句柄，失败返回 `"Name:message"` 由垫片抛 DOMException。
fn create_with<'js>(
    ctx: &Ctx<'js>,
    shared: &Shared,
    f: impl FnOnce(&mut ScriptDom) -> Result<NodeId, DomError>,
) -> JsResult<Value<'js>> {
    match with_inner(ctx, shared, |inner| {
        f(&mut inner.dom).map(|id| inner.dom.handle_of(id))
    })? {
        Ok(handle) => Ok(handle_value(ctx, handle)),
        Err(e) => dom_error_to_js(ctx, &e),
    }
}

/// 变更型原生函数：成功返回 `undefined`，失败返回 `"Name:message"`。
fn unit_or_dom_error<'js, T>(ctx: &Ctx<'js>, r: Result<T, DomError>) -> JsResult<Value<'js>> {
    match r {
        Ok(_) => Ok(Value::new_undefined(ctx.clone())),
        Err(e) => dom_error_to_js(ctx, &e),
    }
}

/// 求值垫片得到初始化函数，以 (globalThis, 私有原生桥, 选项) 调用，取回宿主入口。
fn install_shim<'js>(
    ctx: &Ctx<'js>,
    shared: &Rc<Shared>,
    random_seed: u32,
    max_error_bytes: usize,
) -> JsResult<HostEntry> {
    let bridge = build_native_bridge(ctx, shared)?;
    let init: Function = ctx.eval_with_options(DOM_SHIM_JS, script_eval_options())?;
    let options = Object::new(ctx.clone())?;
    options.set("randomSeed", f64::from(random_seed))?;
    options.set("virtualEpoch", VIRTUAL_EPOCH_MS as f64)?;
    // 垫片上报错误前先按这个 UTF-16 长度截断，避免把超大异常文本整份复制进 Rust。
    options.set("maxErrorChars", max_error_bytes as f64)?;
    let document = {
        let inner = shared.state.borrow();
        inner.dom.handle_of(inner.dom.document)
    };
    options.set("documentHandle", document as f64)?;
    let entry: Object = init.call((ctx.globals(), bridge, options))?;
    let get_fn = |name: &str| -> JsResult<Persistent<Function<'static>>> {
        let f: Function = entry.get(name)?;
        Ok(Persistent::save(ctx, f))
    };
    let host_entry = HostEntry {
        fire_dom_content_loaded: get_fn("fireDomContentLoaded")?,
        fire_load: get_fn("fireLoad")?,
        dispatch_click: get_fn("dispatchClick")?,
        dispatch_focus: get_fn("dispatchFocus")?,
        dispatch_details: get_fn("dispatchDetails")?,
        dispatch_value: get_fn("dispatchValue")?,
        invoke_timer: get_fn("invokeTimer")?,
        dispatch_script_event: get_fn("dispatchScriptEvent")?,
    };
    // 最后一步才存进 Shared：之后 Worker 一定建成，由它的 Drop 负责清空。
    *shared.invalid_node_error.borrow_mut() = Some(get_fn("invalidNodeError")?);
    Ok(host_entry)
}

type NativeFn = for<'js> fn(&Ctx<'js>, &Shared, &[Value<'js>]) -> JsResult<Value<'js>>;

/// 原生桥：普通对象，只作为参数交给垫片初始化函数，不挂到任何全局对象上。
fn build_native_bridge<'js>(ctx: &Ctx<'js>, shared: &Rc<Shared>) -> JsResult<Object<'js>> {
    let functions: &[(&str, NativeFn)] = &[
        ("getNodeInfoJson", native_get_node_info),
        ("getSpecialNode", native_get_special_node),
        ("createSubDocument", native_create_sub_document),
        ("createElem", native_create_elem),
        ("createText", native_create_text),
        ("createComment", native_create_comment),
        ("createFragment", native_create_fragment),
        ("getAttr", native_get_attr),
        ("setAttr", native_set_attr),
        ("removeAttr", native_remove_attr),
        ("hasAttr", native_has_attr),
        ("getAttrsJson", native_get_attrs_json),
        ("getText", native_get_text),
        ("setText", native_set_text),
        ("getInnerHtml", native_get_inner_html),
        ("setInnerHtml", native_set_inner_html),
        ("getOuterHtml", native_get_outer_html),
        ("getParent", native_get_parent),
        ("getSibling", native_get_sibling),
        ("getChildNodesJson", native_get_child_nodes_json),
        ("getChildrenJson", native_get_children_json),
        ("appendChild", native_append_child),
        ("insertBefore", native_insert_before),
        ("removeChild", native_remove_child),
        ("replaceChild", native_replace_child),
        ("cloneNode", native_clone_node),
        ("contains", native_contains),
        ("isConnected", native_is_connected),
        ("comparePos", native_compare_pos),
        ("getById", native_get_by_id),
        ("getByTagJson", native_get_by_tag_json),
        ("getByClassJson", native_get_by_class_json),
        ("queryOne", native_query_one),
        ("queryAllJson", native_query_all_json),
        ("matches", native_matches),
        ("getComputedStyleJson", native_get_computed_style_json),
        ("getRectJson", native_get_rect_json),
        ("activateAnchor", native_activate_anchor),
        ("navigate", native_navigate),
        ("reportError", native_report_error),
        ("scheduleTimer", native_schedule_timer),
        ("cancelTimer", native_cancel_timer),
        ("now", native_now),
        ("arrayLength", native_array_length),
        ("checkpoint", native_checkpoint),
    ];
    let bridge = Object::new(ctx.clone())?;
    for &(name, f) in functions {
        let sh = Rc::clone(shared);
        let func = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            f(&ctx, &sh, &args.0)
        })?
        .with_name(name)?;
        bridge.set(name, func)?;
    }
    Ok(bridge)
}

/// 垫片为节点建包装对象时调用（`wrapNode` 是节点交给脚本的唯一入口）：同时把节点标记为
/// 已暴露，此后它不会被回收、槽位不会被复用。
fn native_get_node_info<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let json = with_node(ctx, sh, h, |inner, id| {
        inner.dom.mark_exposed(id);
        let dom = &inner.dom;
        serde_json::json!({
            "nodeType": dom.nodes[id].kind.node_type(),
            "tag": dom.tag_name(id).unwrap_or(""),
        })
        .to_string()
    })?;
    js_string(ctx, &json)
}

fn native_get_special_node<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    let found = read_node(ctx, sh, h, |dom, id| {
        dom.special_node(id, &name).map(|n| dom.handle_of(n))
    })?;
    Ok(opt_handle_value(ctx, found))
}

fn native_create_sub_document<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _: &[Value<'js>],
) -> JsResult<Value<'js>> {
    create_with(ctx, sh, ScriptDom::create_sub_document)
}

fn native_create_elem<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let tag = arg_str(ctx, args, 0)?;
    create_with(ctx, sh, |dom| dom.create_element(&tag))
}

fn native_create_text<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let text = arg_str(ctx, args, 0)?;
    create_with(ctx, sh, |dom| dom.create_text(&text))
}

fn native_create_comment<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let text = arg_str(ctx, args, 0)?;
    create_with(ctx, sh, |dom| dom.create_comment(&text))
}

fn native_create_fragment<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    _: &[Value<'js>],
) -> JsResult<Value<'js>> {
    create_with(ctx, sh, ScriptDom::create_fragment)
}

fn native_get_attr<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    match read_node(ctx, sh, h, |dom, id| dom.attr(id, &name).map(str::to_owned))? {
        Some(v) => js_string(ctx, &v),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

fn native_set_attr<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    let val = arg_str(ctx, args, 2)?;
    let r = with_node(ctx, sh, h, |inner, id| inner.dom.set_attr(id, &name, &val))?;
    unit_or_dom_error(ctx, r)
}

fn native_remove_attr<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    with_node(ctx, sh, h, |inner, id| inner.dom.remove_attr(id, &name))?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_has_attr<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let name = arg_str(ctx, args, 1)?;
    let has = read_node(ctx, sh, h, |dom, id| dom.has_attr(id, &name))?;
    Ok(Value::new_bool(ctx.clone(), has))
}

fn native_get_attrs_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let pairs = read_node(ctx, sh, h, |dom, id| dom.attrs_pairs(id))?;
    json_value(ctx, &pairs, "[]")
}

fn native_get_text<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let text = read_node(ctx, sh, h, |dom, id| dom.text_content(id))?;
    js_string(ctx, &text)
}

fn native_set_text<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let val = arg_str(ctx, args, 1)?;
    let r = with_node(ctx, sh, h, |inner, id| inner.dom.set_text_content(id, &val))?;
    unit_or_dom_error(ctx, r)
}

fn native_get_inner_html<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let html = read_node(ctx, sh, h, |dom, id| dom.inner_html(id))?;
    js_string(ctx, &html)
}

fn native_set_inner_html<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let html = arg_str(ctx, args, 1)?;
    let r = with_node(ctx, sh, h, |inner, id| {
        inner.dom.set_inner_html(id, &html).map(|inserted| {
            // innerHTML 插入的脚本按规范永不执行（即使之后被移动）。
            for root in inserted {
                for s in inner.dom.script_elements_in(root) {
                    inner.started_scripts.insert(s);
                }
            }
        })
    })?;
    unit_or_dom_error(ctx, r)
}

fn native_get_outer_html<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let html = read_node(ctx, sh, h, |dom, id| dom.outer_html(id))?;
    js_string(ctx, &html)
}

fn native_get_parent<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let parent = read_node(ctx, sh, h, |dom, id| {
        dom.nodes[id].parent.map(|p| dom.handle_of(p))
    })?;
    Ok(opt_handle_value(ctx, parent))
}

fn native_get_sibling<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let delta = arg_i32(ctx, args, 1)?;
    let elems_only = arg_bool(ctx, args, 2)?;
    let sib = read_node(ctx, sh, h, |dom, id| {
        dom.sibling(id, delta, elems_only).map(|s| dom.handle_of(s))
    })?;
    Ok(opt_handle_value(ctx, sib))
}

fn native_get_child_nodes_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let ids = read_node(ctx, sh, h, |dom, id| {
        handles_of(dom, &dom.nodes[id].children)
    })?;
    json_value(ctx, &ids, "[]")
}

fn native_get_children_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let ids = read_node(ctx, sh, h, |dom, id| {
        handles_of(dom, &dom.element_children(id))
    })?;
    json_value(ctx, &ids, "[]")
}

/// 插入类原生函数的公共尾部：变更成功后同步执行新连入文档的内联 `<script>`，
/// 外链脚本排入异步队列。返回值交给垫片（`undefined` 或 `"Name:message"`）。
fn finish_insertion<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    result: Result<Vec<NodeId>, DomError>,
) -> JsResult<Value<'js>> {
    let inserted = match result {
        Ok(v) => v,
        Err(e) => return dom_error_to_js(ctx, &e),
    };
    let to_run = with_inner(ctx, sh, |inner| {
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
        let source = with_inner(ctx, sh, |inner| {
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
            ScriptSource::Error(msg) => with_inner(ctx, sh, |inner| inner.push_error(msg))?,
            ScriptSource::Code(code) => {
                // 与浏览器一致：被插入脚本的异常只上报，不抛给执行插入的调用方；
                // 中断（墙钟 / 预算 / 取消）保持挂起继续上抛，终止整个调用。
                if let Err(e) = ctx.eval_with_options::<(), _>(code, script_eval_options()) {
                    if sh.guard.tripped.get().is_some() {
                        return Err(e);
                    }
                    let text = if e.is_exception() {
                        let exc = ctx.catch();
                        error_text(ctx, exc)
                    } else {
                        e.to_string()
                    };
                    with_inner(ctx, sh, |inner| {
                        inner.push_error(format!("JS 执行失败：{text}"));
                    })?;
                }
            }
        }
    }
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_append_child<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let parent = arg_node(ctx, args, 0)?;
    let child = arg_node(ctx, args, 1)?;
    let result = with_nodes(ctx, sh, [parent, child], |inner, [p, c]| {
        inner.dom.append_child(p, c)
    })?;
    finish_insertion(ctx, sh, result)
}

fn native_insert_before<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let parent = arg_node(ctx, args, 0)?;
    let child = arg_node(ctx, args, 1)?;
    let ref_raw = arg_num(ctx, args, 2)?;
    let result = if ref_raw < 0.0 {
        with_nodes(ctx, sh, [parent, child], |inner, [p, c]| {
            inner.dom.insert_before(p, c, None)
        })?
    } else {
        let ref_child = arg_node(ctx, args, 2)?;
        with_nodes(ctx, sh, [parent, child, ref_child], |inner, [p, c, r]| {
            inner.dom.insert_before(p, c, Some(r))
        })?
    };
    finish_insertion(ctx, sh, result)
}

fn native_remove_child<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let parent = arg_node(ctx, args, 0)?;
    let child = arg_node(ctx, args, 1)?;
    let r = with_nodes(ctx, sh, [parent, child], |inner, [p, c]| {
        inner.dom.remove_child(p, c)
    })?;
    unit_or_dom_error(ctx, r)
}

fn native_replace_child<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let parent = arg_node(ctx, args, 0)?;
    let new_c = arg_node(ctx, args, 1)?;
    let old_c = arg_node(ctx, args, 2)?;
    let result = with_nodes(ctx, sh, [parent, new_c, old_c], |inner, [p, n, o]| {
        inner.dom.replace_child(p, n, o)
    })?;
    finish_insertion(ctx, sh, result)
}

fn native_clone_node<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let deep = arg_bool(ctx, args, 1)?;
    let r = with_node(ctx, sh, h, |inner, id| {
        let dom = &mut inner.dom;
        dom.clone_node(id, deep).map(|c| dom.handle_of(c))
    })?;
    match r {
        Ok(handle) => Ok(handle_value(ctx, handle)),
        Err(e) => dom_error_to_js(ctx, &e),
    }
}

fn native_contains<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let a = arg_node(ctx, args, 0)?;
    let b = arg_node(ctx, args, 1)?;
    let r = with_nodes(ctx, sh, [a, b], |inner, [a, b]| inner.dom.contains(a, b))?;
    Ok(Value::new_bool(ctx.clone(), r))
}

fn native_is_connected<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let r = read_node(ctx, sh, h, |dom, id| dom.is_connected(id))?;
    Ok(Value::new_bool(ctx.clone(), r))
}

fn native_compare_pos<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let a = arg_node(ctx, args, 0)?;
    let b = arg_node(ctx, args, 1)?;
    let r = with_nodes(ctx, sh, [a, b], |inner, [a, b]| {
        i32::from(inner.dom.compare_document_position(a, b))
    })?;
    Ok(Value::new_int(ctx.clone(), r))
}

fn native_get_by_id<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let target = arg_str(ctx, args, 1)?;
    let found = read_node(ctx, sh, h, |dom, root| {
        dom.get_element_by_id(root, &target)
            .map(|n| dom.handle_of(n))
    })?;
    Ok(opt_handle_value(ctx, found))
}

fn native_get_by_tag_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let tag = arg_str(ctx, args, 1)?;
    let ids = read_node(ctx, sh, h, |dom, root| {
        handles_of(dom, &dom.get_elements_by_tag_name(root, &tag))
    })?;
    json_value(ctx, &ids, "[]")
}

fn native_get_by_class_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let cls = arg_str(ctx, args, 1)?;
    let ids = read_node(ctx, sh, h, |dom, root| {
        handles_of(dom, &dom.get_elements_by_class_name(root, &cls))
    })?;
    json_value(ctx, &ids, "[]")
}

fn native_query_one<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let sel = arg_str(ctx, args, 1)?;
    match read_node(ctx, sh, h, |dom, root| {
        dom.query_selector(root, &sel)
            .map(|found| found.map(|n| dom.handle_of(n)))
    })? {
        Ok(found) => Ok(opt_handle_value(ctx, found)),
        Err(e) => Err(Exception::throw_syntax(ctx, &e)),
    }
}

fn native_query_all_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let sel = arg_str(ctx, args, 1)?;
    match read_node(ctx, sh, h, |dom, root| {
        dom.query_selector_all(root, &sel)
            .map(|ids| handles_of(dom, &ids))
    })? {
        Ok(ids) => json_value(ctx, &ids, "[]"),
        Err(e) => Err(Exception::throw_syntax(ctx, &e)),
    }
}

fn native_matches<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let sel = arg_str(ctx, args, 1)?;
    match read_node(ctx, sh, h, |dom, id| {
        crate::selector::matches_selector_list(dom, id, &sel)
    })? {
        Ok(m) => Ok(Value::new_bool(ctx.clone(), m)),
        Err(e) => Err(Exception::throw_syntax(ctx, &e)),
    }
}

fn native_get_computed_style_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    let map = read_node(ctx, sh, h, |dom, id| dom.computed_style_map(id))?;
    json_value(ctx, &map, "{}")
}

fn native_get_rect_json<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    // 若节点未挂树或自身/祖先 display: none 则返回全零框（对齐 jQuery `:visible` 判定）。
    let visible = read_node(ctx, sh, h, |dom, id| dom.is_rendered(id))?;
    let (w, h) = if visible { (100.0, 20.0) } else { (0.0, 0.0) };
    let json = serde_json::json!({
        "x": 0.0, "y": 0.0, "top": 0.0, "left": 0.0,
        "width": w, "height": h, "right": w, "bottom": h
    })
    .to_string();
    js_string(ctx, &json)
}

/// 点击事件未被取消时的 `<a href>` 默认动作：沿祖先找最近的 `<a>`，在用户激活期间记录宿主动作。
fn native_activate_anchor<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let h = arg_node(ctx, args, 0)?;
    with_node(ctx, sh, h, |inner, id| {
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
    })?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_navigate<'js>(ctx: &Ctx<'js>, sh: &Shared, args: &[Value<'js>]) -> JsResult<Value<'js>> {
    let href = arg_str(ctx, args, 0)?;
    with_inner(ctx, sh, |inner| record_host_action(inner, &href))?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_report_error<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let text = arg_str(ctx, args, 0)?;
    with_inner(ctx, sh, |inner| inner.push_error(text))?;
    Ok(Value::new_undefined(ctx.clone()))
}

fn native_schedule_timer<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let delay = arg_num(ctx, args, 0)?;
    let repeat = arg_bool(ctx, args, 1)?;
    let delay_ms = if delay.is_finite() && delay >= 0.0 {
        delay.round() as u64
    } else {
        0
    };
    let id = with_inner(ctx, sh, |inner| {
        if inner.timers.len() >= inner.config.max_timers {
            return None;
        }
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
        Some(id)
    })?;
    match id {
        Some(id) => Ok(Value::new_number(ctx.clone(), id as f64)),
        None => js_string(
            ctx,
            &format!(
                "QuotaExceededError:待触发定时器数超出上限 {}",
                sh.state.borrow().config.max_timers
            ),
        ),
    }
}

fn native_cancel_timer<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    let id = arg_num(ctx, args, 0)?;
    if id.is_finite() && id >= 1.0 {
        with_inner(ctx, sh, |inner| inner.timers.remove(&(id as u64)))?;
    }
    Ok(Value::new_undefined(ctx.clone()))
}

/// 虚拟时钟当前毫秒数（`Date.now()` / `new Date()` 的唯一时间来源）。
fn native_now<'js>(ctx: &Ctx<'js>, sh: &Shared, _: &[Value<'js>]) -> JsResult<Value<'js>> {
    let now = with_inner(ctx, sh, |inner| inner.virtual_now_ms)?;
    Ok(Value::new_number(ctx.clone(), now as f64))
}

/// 真正的 JS 数组（`Array.isArray` 为真且不是 Proxy）返回其 `length`，其他值返回 -1。
/// 垫片据此决定数组方法能否直接交给 QuickJS 的 C 实现（长度已知、读取无副作用）；
/// 同时充当检查点：墙钟超时 / 宿主取消后抛错。
fn native_array_length<'js>(
    ctx: &Ctx<'js>,
    sh: &Shared,
    args: &[Value<'js>],
) -> JsResult<Value<'js>> {
    if sh.guard.expired() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    let v = arg(ctx, args, 0);
    let len = match v.as_object() {
        // 真数组的 `length` 是自有数据属性，读取不会执行脚本。
        Some(obj) if v.is_array() => obj.get::<_, f64>("length")?,
        _ => -1.0,
    };
    Ok(Value::new_number(ctx.clone(), len))
}

/// 检查点：墙钟超时 / 宿主取消后抛错（垫片在可能很慢的 C 内建调用前调用）。
fn native_checkpoint<'js>(ctx: &Ctx<'js>, sh: &Shared, _: &[Value<'js>]) -> JsResult<Value<'js>> {
    if sh.guard.expired() {
        return Err(Exception::throw_internal(ctx, "脚本执行超过墙钟上限"));
    }
    Ok(Value::new_undefined(ctx.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY_DOC: &str = "<html><body></body></html>";

    fn quick() -> ScriptConfig {
        ScriptConfig {
            call_time_limit: Duration::from_millis(100),
            ..ScriptConfig::default()
        }
    }

    /// 让工作线程按 `how` 卡住；宿主在 100 + 200 ms 后放弃并丢弃它（工作线程不应答，
    /// 与机器快慢无关）。
    fn stall(sess: &mut ScriptSession, how: Stall) -> String {
        sess.call(Request::Stall(how))
            .err()
            .expect("卡住的工作线程应被宿主丢弃")
    }

    /// 卡住直到测试放行：返回放行用的发送端（发送或丢弃即放行）。
    fn stall_until_released(sess: &mut ScriptSession) -> mpsc::Sender<()> {
        let (release, wait) = mpsc::channel();
        let err = stall(sess, Stall::UntilReleased(wait));
        assert!(err.contains("墙钟上限"), "{err}");
        release
    }

    fn wait_until(what: &str, within: Duration, cond: impl Fn() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(start.elapsed() < within, "{within:?} 内未满足：{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// 被丢弃线程的名额：达到上限后拒绝新建会话；名额已满时再有会话超时，宿主先等它退出，
    /// 退出了就不占名额；线程全部退出后计数回落到 0。
    ///
    /// 卡住的工作线程只由事件结束（测试放行 / 宿主取消标志），不靠「运算足够慢」或睡眠时长
    /// 维持「仍在运行」，所以计数断言在任何机器上都确定（issue #70）。
    /// 本测试二进制里只有这一个测试会丢弃线程（集成测试在另一个进程），计数不受并行测试干扰；
    /// 因此并发场景也放在同一个测试里顺序执行。
    #[test]
    fn abandoned_workers_are_capped_atomically() {
        // 1. 同时卡住 MAX + 3 个会话：并发超时也不越过上限（多出来的等自己的线程退出）。
        let peak = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let sampler = {
            let (peak, stop) = (Arc::clone(&peak), Arc::clone(&stop));
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    peak.fetch_max(abandoned_worker_count(), Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(1));
                }
            })
        };
        let racers: Vec<_> = (0..MAX_ABANDONED_WORKERS + 3)
            .map(|_| {
                thread::spawn(|| {
                    let mut sess = ScriptSession::new(EMPTY_DOC, quick()).unwrap();
                    // 线程一直卡到宿主置取消标志：名额满时宿主等它退出，退出即不占名额。
                    let err = stall(&mut sess, Stall::UntilCancelled);
                    assert!(err.contains("墙钟上限"), "{err}");
                    sess.worker_monitor()
                })
            })
            .collect();
        let monitors: Vec<_> = racers.into_iter().map(|t| t.join().unwrap()).collect();
        wait_until(
            "并发卡住的线程全部退出",
            Duration::from_secs(3),
            || monitors.iter().all(WorkerMonitor::is_finished),
        );
        wait_until("计数回落到 0", Duration::from_secs(1), || {
            abandoned_worker_count() == 0
        });
        stop.store(true, Ordering::SeqCst);
        sampler.join().unwrap();
        let peak = peak.load(Ordering::SeqCst);
        assert!(peak <= MAX_ABANDONED_WORKERS, "并发超时后计数峰值 {peak}");

        // 2. 占满名额后拒绝新建会话：卡住的线程在放行前一定仍在运行。
        let mut live = ScriptSession::new(EMPTY_DOC, quick()).unwrap();
        let mut monitors = Vec::new();
        let mut releases = Vec::new();
        for _ in 0..MAX_ABANDONED_WORKERS {
            let mut sess = ScriptSession::new(EMPTY_DOC, quick()).unwrap();
            releases.push(stall_until_released(&mut sess));
            monitors.push(sess.worker_monitor());
        }
        assert_eq!(abandoned_worker_count(), MAX_ABANDONED_WORKERS);
        assert!(!scripts_available());
        match ScriptSession::try_new(EMPTY_DOC, quick()) {
            Err(SessionError::Saturated { abandoned }) => {
                assert_eq!(abandoned, MAX_ABANDONED_WORKERS)
            }
            other => panic!("达到上限时应拒绝新建会话：{:?}", other.err()),
        }
        let err = ScriptSession::new(EMPTY_DOC, quick())
            .err()
            .expect("达到上限时应拒绝新建会话");
        assert!(err.contains("被丢弃"), "{err}");

        // 3. 名额已满时已有会话超时：它的线程看到取消标志就退出，宿主等到了，不占名额。
        stall(&mut live, Stall::UntilCancelled);
        assert!(live.worker_monitor().is_finished());
        assert_eq!(abandoned_worker_count(), MAX_ABANDONED_WORKERS);

        // 4. 放行卡住的线程后名额归还，计数回落到 0，可以再新建会话。
        drop(releases);
        wait_until(
            "卡住的线程全部退出",
            Duration::from_secs(5),
            || monitors.iter().all(WorkerMonitor::is_finished),
        );
        wait_until("计数回落到 0", Duration::from_secs(1), || {
            abandoned_worker_count() == 0
        });
        assert!(scripts_available());
        assert!(ScriptSession::new(EMPTY_DOC, quick()).is_ok());
    }

    /// Sonar S905（issue #70）：垫片文件本身必须是唯一一个顶层函数声明，而不是表达式语句
    /// （裸的函数表达式被 Sonar 判为「无副作用的语句」）；求值成函数表达式的括号只在 Rust 侧
    /// 加（[`DOM_SHIM_JS`]）。顶层只允许注释与这一个声明，新增顶层代码会让本测试失败。
    #[test]
    fn dom_shim_file_is_a_single_function_declaration() {
        let src = include_str!("dom_shim.js");
        let top_level: Vec<&str> = src
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with(' ') && !l.starts_with("//"))
            .collect();
        assert_eq!(
            top_level,
            ["function installDom(global, native, options) {", "}"]
        );
        assert!(DOM_SHIM_JS.starts_with('(') && DOM_SHIM_JS.ends_with("\n)"));
    }

    /// 关闭墙钟的会话：宿主不限时等待，执行步预算（含 Rust 侧长操作）是唯一的执行约束，
    /// 同一输入消耗的执行步在任何机器上都相同。
    #[test]
    fn untimed_sessions_are_bounded_by_deterministic_budget() {
        let config = ScriptConfig {
            enforce_call_time_limit: false,
            instruction_budget: 5_000_000,
            ..ScriptConfig::default()
        };
        let run = |code: &str| {
            let mut sess = ScriptSession::new(EMPTY_DOC, config.clone()).unwrap();
            let before = sess.steps_used().unwrap();
            let result = sess.eval_script(code);
            (result, before, sess)
        };
        // 死循环只能由预算终止，报预算耗尽而不是超时。
        let (r, _, sess) = run("for (;;) {}");
        assert!(r.unwrap_err().contains("预算"));
        assert!(sess.is_dead());
        // Rust 侧长操作同样计入预算：2000 次赋值的 JS 开销远小于预算，但每次解析 7000 字节
        // （按字节计步）合计 1400 万步，超过 500 万的预算。
        let (r, _, _) = run(
            "var s = '<i></i>'.repeat(1000); var d = document.createElement('div');\
             for (var i = 0; i < 2000; i++) d.innerHTML = s; 'done'",
        );
        assert!(r.unwrap_err().contains("预算"));
        // 同一脚本两次运行消耗的执行步完全相同。
        let used = || {
            let (r, before, mut sess) = run(
                "var d = document.createElement('div'); d.innerHTML = '<p>x</p>'.repeat(5000);\
                 document.querySelectorAll('p').length",
            );
            assert_eq!(r.unwrap(), "0");
            sess.steps_used().unwrap() - before
        };
        let first = used();
        assert!(first > 0);
        assert_eq!(first, used());
    }
}
