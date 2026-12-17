//! 被动归类顶层脚本未捕获的异常。不向全局对象和原型添加探针，不保留源码和错误原文。
//! 位置来自仓库锁定的 QuickJS-ng。只能证明该处调用失败，不能证明接收者没有被页面替换。
const METHODS: &[&str] = &[
    "getContext",
    "toDataURL",
    "toBlob",
    "play",
    "pause",
    "load",
    "canPlayType",
    "getSelection",
    "createRange",
    "execCommand",
    "requestFullscreen",
    "scrollIntoView",
    "getAnimations",
    "getClientRects",
    "getBBox",
    "getScreenCTM",
    "getTotalLength",
    "attachShadow",
    "createTreeWalker",
    "createNodeIterator",
    "pycmd",
    "fetch",
];
const GLOBALS: &[&str] = &[
    "Audio",
    "Image",
    "ResizeObserver",
    "IntersectionObserver",
    "XMLHttpRequest",
    "WebSocket",
    "DOMMatrix",
    "OffscreenCanvas",
    "AudioContext",
    "fetch",
    "pycmd",
    "getSelection",
    "matchMedia",
    "requestIdleCallback",
];

pub(super) fn missing_call(code: &str, error: &str) -> Option<&'static str> {
    let mut lines = error.lines();
    let message = lines.next()?.strip_prefix("JS 执行失败：")?;
    let frame = lines
        .next()?
        .trim()
        .strip_prefix("at <eval> (eval_script:")?
        .strip_suffix(')')?;
    let (line, column) = frame.split_once(':')?;
    let line = line.parse::<usize>().ok()?.checked_sub(1)?;
    // 首行从文件开头计数，后续行从前一个换行字节计数，栈里显示的列号从 1 起。
    let offset = column
        .parse::<usize>()
        .ok()?
        .checked_sub(if line == 0 { 1 } else { 2 })?;
    let source = code.lines().nth(line)?;
    let tail = source.get(offset..)?;
    let (names, call) = if message == "TypeError: not a function" {
        (METHODS, tail.strip_prefix('.')?.trim_start())
    } else {
        let name = message
            .strip_prefix("ReferenceError: ")?
            .strip_suffix(" is not defined")?;
        if !GLOBALS.contains(&name) || !tail.trim_start().starts_with(name) {
            return None;
        }
        (GLOBALS, tail.trim_start())
    };
    names.iter().copied().find(|name| {
        call.strip_prefix(name)
            .is_some_and(|rest| rest.trim_start().starts_with('('))
    })
}

#[cfg(test)]
mod tests {
    use crate::{ScriptConfig, ScriptSession};
    #[test]
    fn only_known_uncaught_calls_are_counted() {
        let mut s = ScriptSession::new(
            r#"<script>/*絵*/document.createElement('canvas').getContext('2d')</script>
            <script>
document.createElement('audio').play()</script>
            <script>new Audio('secret')</script><script>fetch('private')</script>
            <script>try {document.createRange()} catch(e){}</script>
            <script>const a=1;a()</script><script>privateName()</script>
            <script>throw Error('getContext')</script>
            <script>if(typeof Audio==='undefined')document.body.id='ok'</script>"#,
            ScriptConfig::default(),
        )
        .unwrap();
        let report = s.run_document_scripts().unwrap();
        assert_eq!(report.errors.len(), 7, "{:?}", report.errors);
        assert_eq!(
            report.dom_gaps,
            [("Audio", 1), ("fetch", 1), ("getContext", 1), ("play", 1)].into(),
            "errors: {:?}",
            report.errors
        );
        assert_eq!(s.eval_script("document.body.id").unwrap(), "ok");
        let again = s.run_document_scripts().unwrap();
        assert_eq!(again.dom_gaps, report.dom_gaps);
    }
}
