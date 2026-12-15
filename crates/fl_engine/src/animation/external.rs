//! 脚本运行时（fl_script）交给排版引擎的动画状态。
//!
//! 脚本快照是序列化后的 HTML，动画状态随它一起带过来：`<head>` 末尾的
//! `<meta name="fushi-layout-animations" content="JSON">`（[`MARKER_NAME`]）。标记元素不计入元素序号，
//! 元素按文档先序（不含标记本身）编号。JSON 结构：
//!
//! ```json
//! { "now": 1234,                       // 结算结束时的虚拟时间（文档创建以来的毫秒）
//!   "animations": [
//!     { "el": 5, "pseudo": "", "kind": "css", "name": "spin", "index": 0, "time": 1000 },
//!     { "el": 5, "pseudo": "::before", "kind": "web", "time": 500, "rate": 1,
//!       "timing": { "delay": 0, "endDelay": 0, "fill": "forwards", "iterationStart": 0,
//!                   "iterations": 1, "duration": 1000, "direction": "normal", "easing": "linear" },
//!       "keyframes": [ { "offset": 0, "easing": "linear", "props": [["opacity", "0"]] } ] } ] }
//! ```
//!
//! - `kind`：`css`（CSS 动画，只带当前时间，关键帧与时间参数由引擎从样式求得）、`web`（`element.animate()`）、
//!   `transition`（CSS 过渡，进过渡来源层）；
//! - `time`：动画的当前时间（已含播放速率）；`null` 表示空闲（已取消），不产生效果；
//! - `iterations`：`null` 表示无限。

use std::collections::BTreeMap;

use serde_json::Value;

use super::easing::Easing;
use super::timing::{Direction, FillMode, Timing};

/// 标记元素 `<meta name=…>` 的名字。
pub const MARKER_NAME: &str = fl_script::ANIMATION_MARKER_NAME;

/// 一条脚本侧动画的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Css,
    Web,
    Transition,
}

/// 脚本侧给出的关键帧（偏移已算好）。
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptKeyframe {
    pub offset: f64,
    pub easing: Easing,
    pub props: Vec<(String, String)>,
}

/// 一条脚本侧动画。
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptAnimation {
    pub kind: Kind,
    pub pseudo: String,
    /// CSS 动画的名字与在 `animation-name` 列表里的位置。
    pub name: String,
    pub index: usize,
    /// 当前时间；`None` 为空闲。
    pub time: Option<f64>,
    pub rate: f64,
    pub timing: Timing,
    pub keyframes: Vec<ScriptKeyframe>,
}

/// 整份脚本侧动画状态。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct External {
    pub now: f64,
    /// 元素序号 → 该元素上的动画（按脚本侧的合成顺序）。
    pub by_element: BTreeMap<usize, Vec<ScriptAnimation>>,
}

impl External {
    /// 解析标记内容；格式不对返回 `None`（整份忽略，等同没有脚本侧动画）。
    pub fn parse(json: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(json).ok()?;
        let now = v.get("now")?.as_f64()?;
        let mut out = Self {
            now,
            by_element: BTreeMap::new(),
        };
        for a in v.get("animations")?.as_array()? {
            let el = usize::try_from(a.get("el")?.as_u64()?).ok()?;
            let kind = match a.get("kind")?.as_str()? {
                "css" => Kind::Css,
                "web" => Kind::Web,
                "transition" => Kind::Transition,
                _ => return None,
            };
            let text = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
            let time = a.get("time").and_then(Value::as_f64);
            let mut anim = ScriptAnimation {
                kind,
                pseudo: text("pseudo"),
                name: text("name"),
                index: a.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
                time,
                rate: a.get("rate").and_then(Value::as_f64).unwrap_or(1.0),
                timing: Timing::default(),
                keyframes: Vec::new(),
            };
            if kind != Kind::Css {
                anim.timing = parse_timing(a.get("timing")?)?;
                for k in a.get("keyframes")?.as_array()? {
                    let offset = k.get("offset")?.as_f64()?;
                    let easing = k
                        .get("easing")
                        .and_then(Value::as_str)
                        .and_then(Easing::parse)
                        .unwrap_or(Easing::Linear);
                    let mut props = Vec::new();
                    for pair in k.get("props")?.as_array()? {
                        let pair = pair.as_array()?;
                        props.push((
                            pair.first()?.as_str()?.to_owned(),
                            pair.get(1)?.as_str()?.to_owned(),
                        ));
                    }
                    anim.keyframes.push(ScriptKeyframe {
                        offset,
                        easing,
                        props,
                    });
                }
            }
            out.by_element.entry(el).or_default().push(anim);
        }
        Some(out)
    }
}

fn parse_timing(t: &Value) -> Option<Timing> {
    let num = |k: &str, d: f64| t.get(k).and_then(Value::as_f64).unwrap_or(d);
    let text = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or("");
    let iterations = match t.get("iterations") {
        Some(Value::Null) => f64::INFINITY,
        Some(v) => v.as_f64()?,
        None => 1.0,
    };
    Some(Timing {
        delay: num("delay", 0.0),
        end_delay: num("endDelay", 0.0),
        fill: FillMode::parse(text("fill")).unwrap_or_default(),
        iteration_start: num("iterationStart", 0.0),
        iterations,
        duration: num("duration", 0.0),
        direction: Direction::parse(text("direction")).unwrap_or_default(),
        easing: Easing::parse(text("easing")).unwrap_or(Easing::Linear),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_marker_json() {
        let ext = External::parse(
            r#"{"now":40,"animations":[{"el":3,"kind":"css","name":"a","index":0,"time":null},
            {"el":3,"kind":"web","time":10,"timing":{"duration":20,"iterations":null,"fill":"both"},
             "keyframes":[{"offset":0,"props":[["opacity","0"]]},{"offset":1,"easing":"steps(2)","props":[]}]}]}"#,
        )
        .unwrap();
        let list = &ext.by_element[&3];
        assert_eq!(list[0].time, None);
        assert!(list[1].timing.iterations.is_infinite());
        assert_eq!(list[1].timing.fill, FillMode::Both);
        assert_eq!(list[1].keyframes.len(), 2);
    }
}
