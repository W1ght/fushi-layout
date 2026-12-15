//! 命令行按一次渲染收集样式诊断，不改变级联结果。计数单位为匹配的不同属性值组合及解析到的未知规则。
use serde::Serialize;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
};

#[derive(Default, Serialize)]
pub struct Report {
    pub unknown_properties: BTreeMap<String, usize>,
    pub unsupported_values: BTreeMap<String, usize>,
    pub unknown_at_rules: BTreeMap<String, usize>,
    // 未接入脚本探针时不能将未测记为零。
    pub dom_calls: Option<usize>,
}

#[derive(Default)]
struct Collector {
    report: Report,
    checked: HashSet<(String, String)>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Collector>> = const { RefCell::new(None) };
}

/// 限定到当前渲染线程；提前返回或 panic 时也恢复外层采集状态。
struct Scope(Option<Collector>, std::marker::PhantomData<std::rc::Rc<()>>);

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.with(|state| state.replace(self.0.take()));
    }
}

pub fn collect<T>(render: impl FnOnce() -> T) -> (T, Report) {
    let _scope = Scope(
        ACTIVE.with(|state| state.replace(Some(Collector::default()))),
        std::marker::PhantomData,
    );
    let out = render();
    let report = ACTIVE.with(|state| state.take().expect("采集已开始").report);
    (out, report)
}

pub(super) fn at_rule(name: &str) {
    ACTIVE.with(|state| {
        if let Some(c) = state.borrow_mut().as_mut() {
            *c.report
                .unknown_at_rules
                .entry(name.to_owned())
                .or_default() += 1;
        }
    });
}

pub(super) fn matched(stream: &[(super::DeclKey, &str, &str)]) {
    ACTIVE.with(|state| {
        let mut state = state.borrow_mut();
        let Some(c) = state.as_mut() else { return };
        for &((band, ..), key, value) in stream {
            if !super::is_author_band(band) || key.starts_with("--") {
                continue;
            }
            if !c.checked.insert((key.to_owned(), value.to_owned())) {
                continue;
            }
            if !super::supports::declaration_supported(key, "initial") {
                *c.report
                    .unknown_properties
                    .entry(key.to_owned())
                    .or_default() += 1;
            } else if !super::supports::declaration_supported(key, value) {
                *c.report
                    .unsupported_values
                    .entry(key.to_owned())
                    .or_default() += 1;
            }
        }
    });
}
