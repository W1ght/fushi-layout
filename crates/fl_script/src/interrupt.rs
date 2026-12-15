//! Rust 侧长时间原生操作的协作式中断。
//!
//! QuickJS 的中断回调只在 JS 轮询点（函数调用、循环回跳、正则回溯）被调用，原生桥里的 Rust 代码
//! （选择器匹配、HTML 解析、样式级联、树遍历）不经过这些点。这里给每个工作线程挂一个检查函数
//! （墙钟截止 / 宿主取消，见 `runtime::Guard::expired`），长循环每 [`POLL_INTERVAL`] 步问一次；
//! 一旦返回 `true`，[`Poller`] 此后一直报告中断，调用方尽快返回（结果作废），运行时随即作废会话。
//!
//! 检查函数按线程保存：每个会话独占一个工作线程，不同会话互不影响；没有安装检查函数的线程
//! （例如直接使用 [`crate::dom::ScriptDom`] 的宿主代码与单元测试）永不中断。
//!
//! 询问时同时报告自上次询问以来走过的步数，运行时把它计入会话的执行步预算（issue #70）：
//! Rust 侧的长操作与 JS 一样受确定性的预算约束，不只受墙钟约束。于是同一输入在任何机器上
//! 消耗同样多的执行步，关闭墙钟（`ScriptConfig::enforce_call_time_limit = false`）的会话仍然有界。

use std::cell::RefCell;
use std::rc::Rc;

/// 每走这么多步询问一次检查函数（一次询问是一次 `Instant::now()` 与一次原子读）。
const POLL_INTERVAL: u32 = 1024;

/// 中断检查函数：参数是自上次询问以来新走过的步数（计入执行步预算），返回 `true` 表示应立即停止。
pub(crate) type AbortCheck = Rc<dyn Fn(u64) -> bool>;

thread_local! {
    static CHECK: RefCell<Option<AbortCheck>> = const { RefCell::new(None) };
}

/// 为当前线程安装（`Some`）或卸载（`None`）中断检查函数。
pub(crate) fn install(check: Option<AbortCheck>) {
    CHECK.with(|slot| *slot.borrow_mut() = check);
}

/// 把 `steps` 步工作计入执行步预算并询问一次检查函数。
pub(crate) fn charge_and_check(steps: u64) -> bool {
    CHECK.with(|slot| slot.borrow().as_ref().is_some_and(|check| check(steps)))
}

/// 长循环用的计步器：每 [`POLL_INTERVAL`] 步询问一次，中断后保持中断状态。
#[derive(Debug, Default)]
pub struct Poller {
    steps: u32,
    aborted: bool,
}

impl Poller {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记一步；返回 `true` 表示已被中断，调用方应尽快返回。
    pub fn tick(&mut self) -> bool {
        if self.aborted {
            return true;
        }
        self.steps += 1;
        if self.steps >= POLL_INTERVAL {
            self.steps = 0;
            self.aborted = charge_and_check(u64::from(POLL_INTERVAL));
        }
        self.aborted
    }

    /// 是否已被中断（不计步）。
    pub fn aborted(&self) -> bool {
        self.aborted
    }
}
