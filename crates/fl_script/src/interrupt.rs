//! Rust 侧长时间原生操作的协作式中断。
//!
//! QuickJS 的中断回调只在 JS 轮询点（函数调用、循环回跳、正则回溯）被调用，原生桥里的 Rust 代码
//! （选择器匹配、HTML 解析、样式级联、树遍历）不经过这些点。这里给每个工作线程挂一个检查函数
//! （墙钟截止 / 宿主取消，见 `runtime::Guard::expired`），长循环每 [`POLL_INTERVAL`] 步问一次；
//! 一旦返回 `true`，[`Poller`] 此后一直报告中断，调用方尽快返回（结果作废），运行时随即作废会话。
//!
//! 检查函数按线程保存：每个会话独占一个工作线程，不同会话互不影响；没有安装检查函数的线程
//! （例如直接使用 [`crate::dom::ScriptDom`] 的宿主代码与单元测试）永不中断。

use std::cell::RefCell;
use std::rc::Rc;

/// 每走这么多步询问一次检查函数（一次询问是一次 `Instant::now()` 与一次原子读）。
const POLL_INTERVAL: u32 = 1024;

/// 中断检查函数：返回 `true` 表示应立即停止。
pub(crate) type AbortCheck = Rc<dyn Fn() -> bool>;

thread_local! {
    static CHECK: RefCell<Option<AbortCheck>> = const { RefCell::new(None) };
}

/// 为当前线程安装（`Some`）或卸载（`None`）中断检查函数。
pub(crate) fn install(check: Option<AbortCheck>) {
    CHECK.with(|slot| *slot.borrow_mut() = check);
}

/// 立即询问一次当前线程的检查函数。
pub(crate) fn should_abort() -> bool {
    CHECK.with(|slot| slot.borrow().as_ref().is_some_and(|check| check()))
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
            self.aborted = should_abort();
        }
        self.aborted
    }

    /// 是否已被中断（不计步）。
    pub fn aborted(&self) -> bool {
        self.aborted
    }
}
