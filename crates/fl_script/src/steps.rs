//! 从 load 后的 DOM 收集交互步骤，顺序与校验规则见 docs/interaction-steps.md。
use crate::dom::ScriptDom;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Step {
    Click { click: String },
    Focus { focus: String },
    Details { toggle_details: String },
    SetValue { set_value: String, value: String },
}

impl Step {
    pub(crate) fn selector(&self) -> &str {
        match self {
            Step::Click { click: s }
            | Step::Focus { focus: s }
            | Step::Details { toggle_details: s }
            | Step::SetValue { set_value: s, .. } => s.trim(),
        }
    }
}

/// 先解析全部声明，避免步号越界或格式有误时留下半执行状态。
pub(crate) fn read(dom: &ScriptDom) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for id in dom.script_elements_in(dom.document) {
        if !dom
            .attr(id, "type")
            .is_some_and(|ty| ty.trim().eq_ignore_ascii_case("application/fl-steps"))
        {
            continue;
        }
        let block = dom.text_content(id);
        if block.trim().is_empty() {
            continue;
        }
        // 限制反序列化的中间分配；DOM 另有总配额。
        if block.len() > 256 * 1024 {
            return Err("单个交互步骤声明超过 256 KiB".into());
        }
        steps.extend(
            serde_json::from_str::<Vec<Step>>(block.trim())
                .map_err(|e| format!("交互步骤无效：{e}"))?,
        );
        if steps.len() > 1024 {
            return Err("交互步骤过多".into());
        }
    }
    if steps.iter().any(|s| s.selector().is_empty()) {
        return Err("交互步骤选择器为空".into());
    }
    Ok(steps)
}
