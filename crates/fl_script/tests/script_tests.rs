use std::path::PathBuf;
use std::time::{Duration, Instant};

use fl_script::dom::ScriptDom;
use fl_script::{HostAction, ScriptConfig, ScriptSession};

fn session(html: &str) -> ScriptSession {
    ScriptSession::new(html, ScriptConfig::default()).unwrap()
}

fn body_session() -> ScriptSession {
    session("<!DOCTYPE html><html><body><div id=a></div></body></html>")
}

fn display_of(sess: &mut ScriptSession, selector: &str) -> String {
    sess.with_dom(|dom| {
        let id = dom.query_selector(dom.document, selector).unwrap().unwrap();
        dom.computed_style_map(id).get("display").cloned().unwrap()
    })
    .unwrap()
}

#[test]
fn mdx_styled_entry_script_matches_dom_and_click_toggle() {
    // 复刻词典 MDX 翻译开关与序号标注脚本结构。
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
.tr { display: none; }
.show-tr .tr { display: block; }
</style>
</head>
<body>
<div class="entry" id="e1">
  <span class="toggle" id="t1">CN</span>
  <div class="hw"><h1>lantern</h1><span class="badge">B1</span></div>
  <ol class="senses">
    <li>A portable light. <span class="tr">提灯；灯笼。</span></li>
    <li>The top part of a lighthouse. <span class="tr">灯塔的灯室。</span></li>
    <li>A raised structure on a roof. <span class="tr">屋顶采光亭。</span></li>
  </ol>
  <p>See <a id="ref1" href="entry://lamp">lamp</a> and <a id="aud1" href="sound://lantern_uk.mp3">UK</a>.</p>
</div>
<script>
(function () {
  var entry = document.getElementById('e1');
  entry.classList.add('show-tr');
  document.getElementById('t1').addEventListener('click', function () {
    entry.classList.toggle('show-tr');
  });
  var senses = entry.querySelectorAll('ol.senses > li');
  for (var i = 0; i < senses.length; i++) senses[i].setAttribute('data-n', String(i + 1));
  entry.querySelector('.badge').style.marginLeft = '4px';
})();
</script>
</body>
</html>"#;

    let mut sess = session(html);
    let report = sess.run_document_scripts().unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    sess.with_dom(|dom| {
        let e1 = dom.get_element_by_id(dom.document, "e1").unwrap();
        assert_eq!(dom.attr(e1, "class"), Some("entry show-tr"));

        let trs = dom.query_selector_all(dom.document, ".tr").unwrap();
        assert_eq!(trs.len(), 3);
        assert_eq!(
            dom.computed_style_map(trs[0])
                .get("display")
                .map(String::as_str),
            Some("block")
        );

        let lis = dom
            .query_selector_all(dom.document, "ol.senses > li")
            .unwrap();
        assert_eq!(lis.len(), 3);
        assert_eq!(dom.attr(lis[0], "data-n"), Some("1"));
        assert_eq!(dom.attr(lis[1], "data-n"), Some("2"));
        assert_eq!(dom.attr(lis[2], "data-n"), Some("3"));

        let badge = dom.query_selector(dom.document, ".badge").unwrap().unwrap();
        assert_eq!(dom.attr(badge, "style"), Some("margin-left: 4px"));
    })
    .unwrap();

    assert!(sess.click("#t1").unwrap());
    sess.with_dom(|dom| {
        let e1 = dom.get_element_by_id(dom.document, "e1").unwrap();
        assert_eq!(dom.attr(e1, "class"), Some("entry"));
    })
    .unwrap();
    assert_eq!(display_of(&mut sess, ".tr"), "none");

    assert!(sess.click("#t1").unwrap());
    sess.with_dom(|dom| {
        let e1 = dom.get_element_by_id(dom.document, "e1").unwrap();
        assert_eq!(dom.attr(e1, "class"), Some("entry show-tr"));
    })
    .unwrap();

    assert!(sess.click("#ref1").unwrap());
    assert!(sess.click("#aud1").unwrap());
    assert_eq!(
        sess.host_actions().unwrap(),
        vec![
            HostAction::OpenEntry("lamp".to_owned()),
            HostAction::PlaySound("lantern_uk.mp3".to_owned()),
        ]
    );
}

#[test]
fn dom_mutations_events_bubbling_and_virtual_timers() {
    let html = r#"<!DOCTYPE html>
<html><body>
<div id="outer"><button id="inner">Go</button></div>
<div id="box"></div>
<a id="blocked" href="entry://blocked">Blocked</a>
<script>
var log = [];
document.getElementById('outer').addEventListener('click', function () { log.push('outer'); });
document.getElementById('inner').addEventListener('click', function () {
  log.push('inner');
  var box = document.getElementById('box');
  box.innerHTML = '<ul class="list"><li data-k="a">One</li><li data-k="b">Two</li></ul>';
  var extra = document.createElement('li');
  extra.textContent = 'Three';
  box.querySelector('ul').appendChild(extra);
  setTimeout(function () {
    var second = box.querySelector('li:nth-child(2)');
    second.dataset.done = 'yes';
    second.style.backgroundColor = '#eef';
    log.push('timer');
  }, 120);
});
document.getElementById('blocked').addEventListener('click', function (ev) {
  ev.preventDefault();
  log.push('prevented');
});
</script>
</body></html>"#;

    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    assert!(sess.click("#inner").unwrap());
    assert!(sess.click("#blocked").unwrap());

    let log_str = sess.eval_script("log.join(',')").unwrap();
    assert_eq!(log_str, "inner,outer,timer,prevented");
    // preventDefault() 应阻止默认 entry:// 宿主跳转。
    assert!(sess.host_actions().unwrap().is_empty());

    sess.with_dom(|dom| {
        let li2 = dom
            .query_selector(dom.document, "#box li:nth-child(2)")
            .unwrap()
            .unwrap();
        assert_eq!(dom.text_content(li2), "Two");
        // 属性按书写顺序保存：data-k 在前，脚本后加的 data-done、style 依次追加。
        assert_eq!(
            dom.attrs_pairs(li2),
            vec![
                ("data-k".to_owned(), "b".to_owned()),
                ("data-done".to_owned(), "yes".to_owned()),
                ("style".to_owned(), "background-color: #eef".to_owned()),
            ]
        );
        let all_lis = dom.query_selector_all(dom.document, "#box li").unwrap();
        assert_eq!(all_lis.len(), 3);
    })
    .unwrap();
}

#[test]
fn security_sandbox_blocks_network_traversal_and_infinite_loops() {
    let html = r#"<!DOCTYPE html><html><body><a id="ext" href="https://example.com/x">ext</a></body></html>"#;
    let mut sess = session(html);

    // 不暴露任何联网 API。
    let net_check = sess
        .eval_script(
            "[typeof fetch, typeof XMLHttpRequest, typeof WebSocket, typeof EventSource].join(',')",
        )
        .unwrap();
    assert_eq!(net_check, "undefined,undefined,undefined,undefined");

    // 点击外网链接不产生宿主动作。
    assert!(sess.click("#ext").unwrap());
    assert!(sess.host_actions().unwrap().is_empty());

    // 朴素死循环（含被 try/catch 包住的）由 QuickJS 中断回调在墙钟上限内打断，中断异常不可捕获，
    // 会话作废。
    let mut spin = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            call_time_limit: Duration::from_millis(300),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let t = Instant::now();
    let err = spin
        .eval_script("try { while (true) {} } catch (e) { 'caught' }")
        .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    assert!(err.contains("墙钟"), "应因墙钟上限报错：{err}");
    assert!(spin.is_dead());

    // 拒绝加载 http/https 外链 <script src>：记为脚本错误，不中断文档。
    let remote_html = r#"<!DOCTYPE html><html><head><script src="https://evil.example/x.js"></script></head><body></body></html>"#;
    let mut remote_sess = session(remote_html);
    let report = remote_sess.run_document_scripts().unwrap();
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].contains("拒绝联网"), "{:?}", report.errors);

    // 本地脚本加载与路径穿越拦截。
    let tmp = std::env::temp_dir().join(format!("fl_script_test_{}", std::process::id()));
    let sub = tmp.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(
        sub.join("ok.js"),
        "document.body.setAttribute('data-loaded', '1');",
    )
    .unwrap();
    std::fs::write(
        tmp.join("outside.js"),
        "document.body.setAttribute('data-escape', '1');",
    )
    .unwrap();

    let config = ScriptConfig {
        base_dir: Some(sub.clone()),
        allowed_script_root: Some(sub.clone()),
        ..ScriptConfig::default()
    };
    let ok_html = r#"<!DOCTYPE html><html><body><script src="ok.js?v=1"></script></body></html>"#;
    let mut ok_sess = ScriptSession::new(ok_html, config.clone()).unwrap();
    assert!(ok_sess.run_document_scripts().unwrap().errors.is_empty());
    ok_sess
        .with_dom(|dom| {
            let body = dom.body().unwrap();
            assert_eq!(dom.attr(body, "data-loaded"), Some("1"));
        })
        .unwrap();

    let esc_html =
        r#"<!DOCTYPE html><html><body><script src="../outside.js"></script></body></html>"#;
    let mut esc_sess = ScriptSession::new(esc_html, config).unwrap();
    let report = esc_sess.run_document_scripts().unwrap();
    assert!(report.errors[0].contains("越界路径"), "{:?}", report.errors);
    esc_sess
        .with_dom(|dom| assert_eq!(dom.attr(dom.body().unwrap(), "data-escape"), None))
        .unwrap();

    let _ = std::fs::remove_dir_all(&tmp);
}

// ---------- S1：插入成环 ----------

#[test]
fn s1_cyclic_insertions_throw_hierarchy_request_error() {
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            function attempt(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
            var a = document.getElementById('a');
            var d = document.createElement('div'), e = document.createElement('span');
            d.appendChild(e);
            var f = document.createDocumentFragment(), x = document.createElement('p');
            f.appendChild(x);
            var r = [
              attempt(function () { a.appendChild(a); }),
              attempt(function () { e.appendChild(d); }),
              attempt(function () { x.appendChild(f); }),
              attempt(function () { e.insertBefore(d, null); }),
              attempt(function () { document.body.insertBefore(document.body, a); }),
              attempt(function () { a.replaceChild(document.body, a.firstChild || a); }),
              attempt(function () { a.insertBefore(document.createElement('i'), e); }),
              attempt(function () { a.removeChild(e); }),
            ];
            r.join(',') + '|' + a.isConnected + ',' + d.contains(e) + ',' + e.contains(d);
            "#,
        )
        .unwrap();
    assert_eq!(
        out,
        "HierarchyRequestError,HierarchyRequestError,HierarchyRequestError,HierarchyRequestError,\
HierarchyRequestError,NotFoundError,NotFoundError,NotFoundError|true,true,false"
    );
    // 树没有成环：序列化正常结束。
    let html = sess.serialize_html().unwrap();
    assert!(html.contains(r#"<div id="a"></div>"#), "{html}");
}

// ---------- S2：私有原生桥与伪造节点 ----------

#[test]
fn s2_native_bridge_is_private_and_forged_ids_never_panic() {
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            function attempt(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
            var a = document.getElementById('a');
            var textGetter = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent').get;
            [
              typeof __fl_dom, typeof __fl_internal,
              attempt(function () { a.appendChild({ _id: 1e9 }); }),
              attempt(function () { a.appendChild({ _id: 1 }); }),
              attempt(function () { 'use strict'; a._id = 99999999; }),
              attempt(function () { Node.prototype.appendChild.call({ _id: 99999999 }, a); }),
              attempt(function () { textGetter.call({ _id: 99999999 }); }),
              attempt(function () { Element.prototype.setAttribute.call({ _id: -5 }, 'x', 'y'); }),
              attempt(function () { getComputedStyle({ _id: 1e9 }); }),
            ].join(',');
            "#,
        )
        .unwrap();
    assert_eq!(
        out,
        "undefined,undefined,TypeError,TypeError,TypeError,InvalidNodeTypeError,TypeError,RangeError,TypeError"
    );
    // 会话仍然健康。
    assert_eq!(
        sess.eval_script("document.body.children.length").unwrap(),
        "1"
    );
}

// ---------- S3：深嵌套不耗尽调用栈 ----------

#[test]
fn s3_deep_trees_are_traversed_iteratively() {
    // 直接用 DOM API 造 20 万层嵌套（不设深度上限），所有遍历 / 序列化 / 克隆都不能递归爆栈。
    let mut dom = ScriptDom::parse_document("<!DOCTYPE html><html><body></body></html>");
    // 自底向上造链（插入校验只看父链，保持线性时间）。
    let deepest = dom.create_element("div").unwrap();
    let leaf_text = dom.create_text("leaf").unwrap();
    dom.append_child(deepest, leaf_text).unwrap();
    let mut top = deepest;
    for _ in 1..200_000 {
        let n = dom.create_element("div").unwrap();
        dom.append_child(n, top).unwrap();
        top = n;
    }
    let cur = deepest;
    dom.append_child(dom.body().unwrap(), top).unwrap();
    let html = dom.serialize_document();
    assert_eq!(html.matches("<div>").count(), 200_000);
    let body = dom.body().unwrap();
    assert_eq!(dom.text_content(body), "leaf");
    assert_eq!(dom.get_elements_by_tag_name(body, "div").len(), 200_000);
    assert_eq!(dom.query_selector_all(body, "div:empty").unwrap().len(), 0);
    let copy = dom.clone_node(body, true).unwrap();
    assert_eq!(dom.outer_html(copy).len(), dom.outer_html(body).len());
    assert!(dom.is_connected(cur));

    // 会话里脚本造深树受 max_dom_depth 限制，抛 QuotaExceededError，序列化正常。
    let mut sess = body_session();
    let out = sess
        .eval_script(
            r#"
            var cur = document.body, depth = 0, err = '';
            try {
              for (var i = 0; i < 200000; i++) { var n = document.createElement('div'); cur.appendChild(n); cur = n; depth++; }
            } catch (e) { err = e.name; }
            err + ':' + (depth < 600);
            "#,
        )
        .unwrap();
    assert_eq!(out, "QuotaExceededError:true");
    assert!(sess.serialize_html().unwrap().len() > 1000);
    // 深层 :not() 嵌套被拒绝而不是递归爆栈。
    let nested = format!(
        "try {{ document.querySelector('{}div{}'); 'ok' }} catch (e) {{ e.name }}",
        ":not(".repeat(5_000),
        ")".repeat(5_000)
    );
    assert_eq!(sess.eval_script(&nested).unwrap(), "SyntaxError");
}

// ---------- S4：墙钟 / 指令预算 / 资源上限 ----------

fn timed_config() -> ScriptConfig {
    ScriptConfig {
        call_time_limit: Duration::from_millis(500),
        ..ScriptConfig::default()
    }
}

#[test]
fn s4_nested_loops_through_calls_hit_wall_clock() {
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    let t = Instant::now();
    // 每帧循环数都低于单帧上限，但总量远超墙钟预算。
    let err = sess
        .eval_script(
            "function f(){ var k=0; for (var i=0;i<100000;i++){k++;} return k; } \
             var n=0; for (var j=0;j<1000000;j++){ n+=f(); } n",
        )
        .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(err.contains("墙钟") || err.contains("指令预算"), "{err}");
    assert!(sess.is_dead());
    assert!(sess.eval_script("1").unwrap_err().contains("作废"));
}

#[test]
fn s4_callbacks_inside_natives_are_bounded() {
    // forEach 回调里跑的代码同样会被 QuickJS 中断回调打断（墙钟 / 指令预算）。
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    let t = Instant::now();
    let err = sess
        .eval_script(
            "var a = new Array(1000000).fill(0); \
             a.forEach(function(){ var k=0; for (var i=0;i<100000;i++){k++;} });",
        )
        .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(err.contains("作废"), "{err}");

    // 指令预算：会话生命周期内的总执行步（QuickJS 轮询计数）有硬上限。
    let mut small = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            instruction_budget: 3_000_000,
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let err = small
        .eval_script("[1,2,3].forEach(function(){ for(;;){ [0].map(function(x){return x;}); } })")
        .unwrap_err();
    assert!(err.contains("指令预算") || err.contains("墙钟"), "{err}");
    assert!(small.is_dead());
}

#[test]
fn s4_settle_timers_is_bounded() {
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    sess.eval_script("setInterval(function(){ var k=0; for (var i=0;i<1000000;i++){k++;} }, 16);")
        .unwrap();
    let t = Instant::now();
    let err = sess.settle_timers().unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(err.contains("作废"), "{err}");
}

#[test]
fn s4_catastrophic_regex_returns_control_to_host() {
    // QuickJS 的正则回溯会轮询中断回调：墙钟上限内在引擎内被打断，会话作废。
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    let t = Instant::now();
    let err = sess
        .eval_script("/^(a+)+$/.test('a'.repeat(40) + 'b')")
        .unwrap_err();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert!(err.contains("作废"), "{err}");
    assert!(sess.is_dead());
}

#[test]
fn s4_memory_and_dom_quotas() {
    let mut sess = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            max_dom_nodes: 1_000,
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let out = sess
        .eval_script(
            r#"
            function attempt(f) { try { f(); return 'ok'; } catch (e) { return e.name; } }
            var made = 0;
            var r1 = attempt(function () { for (;;) { document.createElement('i'); made++; } });
            var r2 = attempt(function () { document.body.innerHTML = '<b></b>'.repeat(5000); });
            var r3 = attempt(function () { new ArrayBuffer(64 * 1024 * 1024); });
            [r1, made < 1000, r2, r3].join(',');
            "#,
        )
        .unwrap();
    // ArrayBuffer 不再单设上限，统一受 JS 堆上限约束：超限抛 QuickJS 的 InternalError（out of memory）。
    assert_eq!(
        out,
        "QuotaExceededError,true,QuotaExceededError,InternalError"
    );
}

// ---------- H1：本地脚本路径在访问文件系统前拒绝 ----------

#[test]
fn h1_unc_absolute_and_device_paths_rejected_before_fs_access() {
    let tmp = std::env::temp_dir().join(format!("fl_script_h1_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let srcs = [
        r"\\evil-host\share\x.js",
        "//evil-host/share/x.js",
        r"\??\UNC\evil-host\share\x.js",
        "C:/Windows/x.js",
        "c:x.js",
        "/etc/x.js",
        r"\x.js",
        "file:///etc/x.js",
        "data:text/javascript,1",
        "CON.js",
        "sub/nul",
        "../x.js",
        "a/../../x.js",
    ];
    let html: String = srcs
        .iter()
        .map(|s| format!("<script src=\"{s}\"></script>"))
        .collect();
    let mut sess = ScriptSession::new(
        &format!("<html><body>{html}</body></html>"),
        ScriptConfig {
            base_dir: Some(tmp.clone()),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(report.errors.len(), srcs.len(), "{:?}", report.errors);
    for err in &report.errors {
        // 「找不到本地脚本」意味着已经去文件系统找过，不允许出现。
        assert!(
            err.contains("拒绝") && !err.contains("找不到"),
            "未在访问文件系统前拒绝：{err}"
        );
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---------- H2：宿主动作只来自用户点击 ----------

#[test]
fn h2_host_actions_require_host_driven_click_and_are_capped() {
    let html = r#"<!DOCTYPE html><html><body>
<a id="l" href="entry://lamp">lamp</a><button id="b">b</button>
<script>
location.href = 'entry://auto';
document.getElementById('l').click();
for (var i = 0; i < 1000; i++) { location.href = 'sound://spam' + i + '.mp3'; }
document.getElementById('b').addEventListener('click', function () {
  for (var i = 0; i < 1000; i++) { location.href = 'entry://flood' + i; }
  document.getElementById('l').click();
});
</script></body></html>"#;
    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    sess.eval_script("location.href = 'entry://later'; document.getElementById('l').click();")
        .unwrap();
    assert!(sess.host_actions().unwrap().is_empty());

    // 一次宿主点击最多产生一个宿主动作。
    assert!(sess.click("#b").unwrap());
    assert_eq!(
        sess.take_host_actions().unwrap(),
        vec![HostAction::OpenEntry("flood0".to_owned())]
    );
    assert!(sess.click("#l").unwrap());
    assert_eq!(
        sess.take_host_actions().unwrap(),
        vec![HostAction::OpenEntry("lamp".to_owned())]
    );
}

// ---------- H3：宿主入口不可篡改 ----------

#[test]
fn h3_host_entry_points_cannot_be_hijacked() {
    let html = r#"<!DOCTYPE html><html><body><button id="b">b</button>
<script>
var hits = 0;
document.getElementById('b').addEventListener('click', function () { hits++; });
globalThis.__fl_internal = { clickSelector: function () { return true; } };
Document.prototype.querySelector = function () { return document.body; };
EventTarget.prototype.dispatchEvent = function () { return true; };
HTMLElement.prototype.click = function () {};
</script></body></html>"#;
    let mut sess = session(html);
    sess.run_document_scripts().unwrap();
    assert!(!sess.click("#nonexist").unwrap());
    assert!(sess.click("#b").unwrap());
    // 宿主点击用的是初始化时捕获的原始 dispatch，监听器照常收到事件。
    assert_eq!(sess.eval_script("hits").unwrap(), "1");
}

// ---------- C1：脚本报错不打断后续 ----------

#[test]
fn c1_script_errors_do_not_stop_later_scripts_or_lifecycle() {
    let html = r#"<!DOCTYPE html><html><body>
<script>var log = ['s1']; throw new Error('boom');</script>
<script src="missing.js"></script>
<script>log.push('s3');
document.addEventListener('DOMContentLoaded', function () { log.push('dcl'); throw new TypeError('in listener'); });
document.addEventListener('DOMContentLoaded', function () { log.push('dcl2'); });
window.addEventListener('load', function () { log.push('load'); setTimeout(function () { log.push('timer'); }, 50); });
</script>
<script>syntax error here(</script>
<script>log.push('s5');</script>
</body></html>"#;
    let mut sess = session(html);
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(
        sess.eval_script("log.join(',')").unwrap(),
        "s1,s3,s5,dcl,dcl2,load,timer"
    );
    assert_eq!(report.errors.len(), 4, "{:?}", report.errors);
    assert!(report.errors[0].contains("boom"));
    assert!(report.errors[1].contains("未配置本地脚本目录"));
    // QuickJS 的解析错误是 SyntaxError 异常（Boa 时代的「JS 语法错误」前缀不再单列）。
    assert!(
        report.errors[2].contains("SyntaxError"),
        "{:?}",
        report.errors
    );
    assert!(report.errors[3].contains("in listener"));
}

// ---------- C2：:not() 内的非法选择器 ----------

#[test]
fn c2_invalid_selector_inside_not_throws() {
    let mut sess =
        session("<!DOCTYPE html><html><body><ul><li class=x>a</li><li>b</li></ul></body></html>");
    let out = sess
        .eval_script(
            r#"
            function q(s) { try { return String(document.querySelectorAll(s).length); } catch (e) { return e.name; } }
            [q('li:visible'), q('li:not(:visible)'), q('li:not(:hover)'), q('li:not(.x)'),
             q('li:not(li:not(.x))'), q('li:not()')].join(',');
            "#,
        )
        .unwrap();
    assert_eq!(out, "SyntaxError,SyntaxError,SyntaxError,1,1,SyntaxError");
}

// ---------- C3：getComputedStyle 按特异性 / !important 级联 ----------

#[test]
fn c3_computed_style_respects_specificity_and_importance() {
    let html = r#"<!DOCTYPE html><html><head><style>
#x { display: block; } .y { display: none; }
span.z { display: inline-block; } .z { display: none; }
.w { display: flex !important; } #w { display: none; }
.v { display: none !important; }
div p { display: none; } p { display: block; }
</style></head><body>
<span id="x" class="y">a</span>
<span class="z">b</span>
<span id="w" class="w">c</span>
<span class="v" style="display: block">d</span>
<span class="v" id="vi" style="display: inline !important">e</span>
<div><p id="p">f</p></div>
</body></html>"#;
    let mut sess = session(html);
    assert_eq!(display_of(&mut sess, "#x"), "block");
    assert_eq!(display_of(&mut sess, ".z"), "inline-block");
    assert_eq!(display_of(&mut sess, "#w"), "flex");
    assert_eq!(display_of(&mut sess, ".v"), "none");
    assert_eq!(display_of(&mut sess, "#vi"), "inline");
    assert_eq!(display_of(&mut sess, "#p"), "none");
    assert_eq!(
        sess.eval_script("getComputedStyle(document.getElementById('x')).display")
            .unwrap(),
        "block"
    );
}

// ---------- C4：动态插入的脚本 ----------

#[test]
fn c4_dynamically_inserted_scripts_execute() {
    let tmp = std::env::temp_dir().join(format!("fl_script_c4_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("dyn.js"), "log.push('external');").unwrap();
    let html = r#"<!DOCTYPE html><html><head></head><body><div id="box"></div><script>
var log = [];
var s = document.createElement('script');
s.text = "log.push('appended')";
var holder = document.createElement('div');
holder.appendChild(s);              // 未连入文档：不执行
log.push('detached');
document.head.appendChild(holder);  // 连入文档：同步执行
log.push('after-append');
document.head.appendChild(s);       // 已执行过：不重复
document.getElementById('box').innerHTML = "<script>log.push('innerHTML')<\/script>";
document.body.appendChild(document.getElementById('box').firstChild); // innerHTML 来的脚本永不执行
var bad = document.createElement('script');
bad.textContent = "throw new Error('dyn-fail')";
document.body.appendChild(bad);     // 报错只上报，不抛给调用方
log.push('after-bad');
var ext = document.createElement('script');
ext.src = 'dyn.js';
document.body.appendChild(ext);     // 外链：异步执行
log.push('sync-end');
</script></body></html>"#;
    let mut sess = ScriptSession::new(
        html,
        ScriptConfig {
            base_dir: Some(tmp.clone()),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let report = sess.run_document_scripts().unwrap();
    assert_eq!(
        sess.eval_script("log.join(',')").unwrap(),
        "detached,appended,after-append,after-bad,sync-end,external"
    );
    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
    assert!(report.errors[0].contains("dyn-fail"));
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---------- C5：协议识别、确定性、属性顺序 ----------

#[test]
fn c5_protocol_case_whitespace_determinism_and_attribute_order() {
    let html = "<!DOCTYPE html><html><body>\
<a id=l href='ENTRY://Lamp'>x</a><a id=m href=' \tentry://lamp\n'>y</a><a id=s href='Sound://a.mp3'>z</a>\
<p id=p title=t data-z=1 class=c data-a=2>p</p></body></html>";
    let mut sess = session(html);
    for sel in ["#l", "#m", "#s"] {
        assert!(sess.click(sel).unwrap());
    }
    assert_eq!(
        sess.host_actions().unwrap(),
        vec![
            HostAction::OpenEntry("Lamp".to_owned()),
            HostAction::OpenEntry("lamp".to_owned()),
            HostAction::PlaySound("a.mp3".to_owned()),
        ]
    );

    let probe = "[Date.now(), new Date().getTime(), new Date().getHours(), \
                 new Date(0).getTimezoneOffset(), Math.random(), Math.random()].join(',')";
    let first = sess.eval_script(probe).unwrap();
    let mut other = session("<html><body></body></html>");
    assert_eq!(other.eval_script(probe).unwrap(), first);
    assert!(
        first.starts_with("1700000000000,1700000000000,22,0,"),
        "{first}"
    );
    // 本地时间格式化、多参数构造与不带时区的解析都按 UTC（与宿主机时区无关），不暴露真实时钟。
    assert_eq!(
        other
            .eval_script(
                "[String(new Date(0)), new Date(2020, 0, 2, 3, 4, 5).getTime(), \
                 Date.parse('2020-01-02T03:04:05'), new Date(0).toLocaleString(), \
                 typeof performance, new Date(0) instanceof Date].join('|')"
            )
            .unwrap(),
        "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)|1577934245000|\
         1577934245000|1/1/1970, 12:00:00 AM|undefined|true"
    );

    sess.eval_script("var p = document.getElementById('p'); p.setAttribute('id', 'p2'); p.setAttribute('aria-x', '1');")
        .unwrap();
    let html_out = sess.serialize_html().unwrap();
    assert!(
        html_out.contains(r#"<p id="p2" title="t" data-z="1" class="c" data-a="2" aria-x="1">"#),
        "{html_out}"
    );
}

// ---------- Q1–Q3：QuickJS 原生防护（Boa 0.20 下分别是进程崩溃 / 不受限 / 不可中断） ----------

#[test]
fn q1_deep_nesting_reports_error_instead_of_crashing() {
    // Boa 0.20 在 release 约 7 千层、debug 约 1 千层即栈溢出让整个进程中止；QuickJS 受
    // `max_stack_size` 约束，抛 RangeError，会话继续可用。
    let mut sess = session("<html><body></body></html>");
    let depth = 100_000;
    let literal = format!("var x = {}1{}; 'ok'", "[".repeat(depth), "]".repeat(depth));
    let err = sess.eval_script(&literal).unwrap_err();
    assert!(err.contains("RangeError"), "数组字面量：{err}");

    let json_src = format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
    sess.eval_script(&format!("var deepJson = '{json_src}'; deepJson.length"))
        .unwrap();
    let err = sess.eval_script("JSON.parse(deepJson)").unwrap_err();
    assert!(err.contains("RangeError"), "JSON.parse：{err}");

    sess.eval_script("var deep = []; for (var i = 0; i < 100000; i++) deep = [deep]; 0")
        .unwrap();
    let err = sess.eval_script("JSON.stringify(deep).length").unwrap_err();
    assert!(err.contains("RangeError"), "JSON.stringify：{err}");
    let err = sess.eval_script("String(deep).length").unwrap_err();
    assert!(err.contains("RangeError"), "String(嵌套数组)：{err}");

    // 栈上限异常是普通异常：脚本可以捕获，会话不作废。
    assert_eq!(
        sess.eval_script("try { JSON.parse(deepJson); 'no' } catch (e) { e.name }")
            .unwrap(),
        "RangeError"
    );
    assert!(!sess.is_dead());
    assert_eq!(sess.eval_script("1 + 1").unwrap(), "2");
}

#[test]
fn q2_large_allocations_hit_memory_limit() {
    // Boa 0.20 没有堆上限，'x'.repeat(2**28) 会真的分配约 512 MiB；QuickJS 受 `memory_limit` 约束。
    let mut sess = ScriptSession::new(
        "<html><body></body></html>",
        ScriptConfig {
            memory_limit: 32 * 1024 * 1024,
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let t = Instant::now();
    let err = sess.eval_script("'x'.repeat(2 ** 28).length").unwrap_err();
    assert!(err.contains("out of memory"), "{err}");
    let out = sess
        .eval_script(
            "var keep = []; \
             try { for (;;) keep.push(new Array(100000).fill(1)); } \
             catch (e) { keep = null; e.message }",
        )
        .unwrap();
    assert_eq!(out, "out of memory");
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    // 超限后释放引用即可继续使用会话。
    assert!(!sess.is_dead());
    assert_eq!(
        sess.eval_script("document.body.appendChild(document.createElement('p')); 'ok'")
            .unwrap(),
        "ok"
    );
}

#[test]
fn q3_catastrophic_regex_is_interrupted_inside_engine() {
    // Boa 的 regress 回溯不可中断，只能靠宿主丢弃线程（线程在后台继续跑）。QuickJS-ng 的 libregexp
    // 每 1 万回溯步轮询一次中断回调：墙钟上限一到就在引擎内被打断（不可被 catch），工作线程正常
    // 返回作废应答，而不是走宿主「限时等待超时 → 丢弃线程」的兜底路径。
    let mut sess = ScriptSession::new("<html><body></body></html>", timed_config()).unwrap();
    let t = Instant::now();
    let err = sess
        .eval_script("try { /^(a+)+$/.test('a'.repeat(40) + 'b') } catch (e) { 'caught' }")
        .unwrap_err();
    let elapsed = t.elapsed();
    assert!(elapsed >= Duration::from_millis(500), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(700), "{elapsed:?}");
    assert_eq!(err, "脚本执行超过墙钟上限，会话已作废");
    assert!(sess.is_dead());
}

// ---------- 真实 jQuery 3.7.1 ----------

/// 仓库内固定的官方 jQuery 3.7.1 min（PR #34 合入的词典语料，见同目录 manifest.json 的 sha256）。
fn repo_jquery_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js")
}

#[test]
fn real_jquery_3_7_1_runs_in_quickjs_dom_subset() {
    {
        let path = repo_jquery_path();
        let label = "jquery-3.7.1.min.js";
        let test_anim = true;
        let jq_code = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()));
        let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
<style>
.panel { display: none; }
.active { color: #1d4e89; }
</style>
</head>
<body>
<div class="dict-entry">
  <button id="btn">Toggle</button>
  <button id="anim-btn">Fade</button>
  <div id="panel" class="panel"><p>Definition body</p></div>
  <div id="note" style="display: none;">Animated note</div>
  <div id="html-target"></div>
</div>
</body>
</html>"#;

        let config = ScriptConfig {
            call_time_limit: Duration::from_secs(20),
            ..ScriptConfig::default()
        };
        let t0 = Instant::now();
        let mut sess = ScriptSession::new(html, config).unwrap();
        let t_init = t0.elapsed();

        let t1 = Instant::now();
        sess.eval_script(&jq_code).unwrap();
        let t_jq = t1.elapsed();

        let t2 = Instant::now();
        sess.eval_script(
            r#"
            window.jqLog = [];
            $(document).ready(function () {
              $('#btn').addClass('ready').attr('data-wired', '1').css('padding-left', '6px');
              $('#btn').on('click', function () {
                $('#panel').toggle();
                $(this).toggleClass('active');
              });
              $('#anim-btn').on('click', function () {
                if (typeof $('#note').fadeIn === 'function') {
                  $('#note').fadeIn(200);
                } else {
                  $('#note').show();
                }
              });
              // jQuery DOMEval：.html() 里的 <script> 由 jQuery 抽出后 appendChild 执行。
              $('#html-target').html('<span>x</span><script>window.jqLog.push("domeval")<\/script>');
            });
            "#,
        )
        .unwrap();
        let report = sess.run_document_scripts().unwrap();
        assert!(report.errors.is_empty(), "{label}: {:?}", report.errors);
        let t_ready = t2.elapsed();
        assert_eq!(sess.eval_script("jqLog.join(',')").unwrap(), "domeval");

        sess.with_dom(|dom| {
            let btn = dom.get_element_by_id(dom.document, "btn").unwrap();
            assert_eq!(dom.attr(btn, "class"), Some("ready"));
            assert_eq!(dom.attr(btn, "data-wired"), Some("1"));
            assert_eq!(dom.attr(btn, "style"), Some("padding-left: 6px"));
        })
        .unwrap();

        let t3 = Instant::now();
        assert!(sess.click("#btn").unwrap());
        let t_click = t3.elapsed();

        sess.with_dom(|dom| {
            let btn = dom.get_element_by_id(dom.document, "btn").unwrap();
            assert_eq!(dom.attr(btn, "class"), Some("ready active"));
        })
        .unwrap();
        assert_eq!(display_of(&mut sess, "#panel"), "block");

        assert!(sess.click("#btn").unwrap());
        assert_eq!(display_of(&mut sess, "#panel"), "none");

        if test_anim {
            assert!(sess.click("#anim-btn").unwrap());
            assert_eq!(display_of(&mut sess, "#note"), "block");
        }

        eprintln!(
            "[fl_script benchmark] {label}: init={:.2}ms, load_jq={:.2}ms, ready={:.2}ms, click={:.2}ms",
            t_init.as_secs_f64() * 1000.0,
            t_jq.as_secs_f64() * 1000.0,
            t_ready.as_secs_f64() * 1000.0,
            t_click.as_secs_f64() * 1000.0,
        );
    }
}

// ---------------------------------------------------------------------------
// 审查回归：Rust 侧配额、不经轮询点的长操作、垫片函数泄漏、Date 与文本节点回收。
// ---------------------------------------------------------------------------

fn quick_config(ms: u64) -> ScriptConfig {
    ScriptConfig {
        call_time_limit: Duration::from_millis(ms),
        ..ScriptConfig::default()
    }
}

/// 宿主丢弃 / 作废会话并 drop 之后，工作线程必须在 `within` 内退出（不再空转）。
fn assert_worker_exits(sess: ScriptSession, within: Duration) {
    let monitor = sess.worker_monitor();
    drop(sess);
    let start = Instant::now();
    while !monitor.is_finished() {
        assert!(
            start.elapsed() < within,
            "drop 会话 {within:?} 后工作线程仍在运行"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn quota_set_attribute_bytes_is_catchable() {
    // 原探针：40 × 16 MiB 属性值，修复前 Rust 侧持有 640 MiB。
    // 造 16 MiB 字符串在 debug 构建、并行负载下可能超过默认 2 s 墙钟：放宽墙钟（本测试不测时间）。
    let mut sess = ScriptSession::new(
        "<!DOCTYPE html><html><body><div id=a></div></body></html>",
        quick_config(60_000),
    )
    .unwrap();
    let r = sess
        .eval_script(
            "var e = document.body; var r = 'ok';\
             try { for (var i = 0; i < 40; i++) e.setAttribute('a' + i, 'x'.repeat(16 << 20)); }\
             catch (err) { r = err.name + ':' + (err instanceof DOMException) + ':' + i; } r",
        )
        .unwrap();
    assert_eq!(r, "QuotaExceededError:true:1");
    let max = ScriptConfig::default().max_dom_string_bytes;
    let held = sess.with_dom(|d| d.string_bytes()).unwrap();
    assert!(held <= max, "DOM 字符串 {held} 字节超过配额 {max}");
    // 覆盖同名属性按增量记账，移除属性退还额度。
    let r = sess
        .eval_script(
            "for (var j = 0; j < 100; j++) e.setAttribute('a0', 'y'.repeat(1 << 20));\
             e.removeAttribute('a0');\
             e.setAttribute('z', 'w'.repeat(16 << 20)); e.getAttribute('z').length",
        )
        .unwrap();
    assert_eq!(r, (16 << 20).to_string());
}

#[test]
fn quota_attribute_count_is_catchable() {
    // 20 万次原生调用：debug 构建较慢，放宽墙钟（本测试不测时间）。
    let mut sess = ScriptSession::new("<html><body></body></html>", quick_config(60_000)).unwrap();
    let r = sess
        .eval_script(
            "var r = 'ok'; try { for (var i = 0; i < 3000; i++) {\
               var d = document.createElement('div');\
               for (var k = 0; k < 100; k++) d.setAttribute('a' + k, ''); } }\
             catch (err) { r = err.name + ':' + (i * 100 + k); } r",
        )
        .unwrap();
    let max = ScriptConfig::default().max_dom_attributes;
    assert_eq!(r, format!("QuotaExceededError:{max}"));
    assert!(sess.with_dom(|d| d.attribute_count()).unwrap() <= max);
}

#[test]
fn quota_text_content_bytes_is_catchable() {
    // 原探针：40 个 16 MiB 文本节点。
    let mut sess = body_session();
    let r = sess
        .eval_script(
            "var r = 'ok'; try { for (var i = 0; i < 40; i++) {\
               var d = document.createElement('div'); d.textContent = 'x'.repeat(16 << 20);\
               document.body.appendChild(d); } } catch (err) { r = err.name + ':' + i; } r",
        )
        .unwrap();
    assert_eq!(r, "QuotaExceededError:1");
    let max = ScriptConfig::default().max_dom_string_bytes;
    assert!(sess.with_dom(|d| d.string_bytes()).unwrap() <= max);
    // innerHTML 解析出的文本同样计入同一配额（已有 16 MiB，再解析 17 MiB 文本即超限）。
    let r = sess
        .eval_script(
            "var q = document.createElement('div'); document.body.appendChild(q);\
             try { q.innerHTML = '<p>' + 'x'.repeat(17 << 20) + '</p>'; 'ok' }\
             catch (err) { err.name + ':' + q.childNodes.length }",
        )
        .unwrap();
    assert_eq!(r, "QuotaExceededError:0");
}

#[test]
fn listener_errors_are_bounded_in_rust() {
    // 原探针：64 个监听器各抛 16 MiB 字符串，修复前 errors 达 1024 MiB。
    let html = "<html><body><button id=b></button><script>\
        var b = document.getElementById('b');\
        for (var i = 0; i < 64; i++) b.addEventListener('click', function () { throw 'x'.repeat(16 << 20); });\
        b.addEventListener('click', function () { document.body.setAttribute('data-last', 'ran'); });\
        </script></body></html>";
    let mut sess = ScriptSession::new(html, quick_config(20_000)).unwrap();
    sess.run_document_scripts().unwrap();
    assert!(sess.click("#b").unwrap());
    let errors = sess.take_script_errors().unwrap();
    let total: usize = errors.iter().map(String::len).sum();
    let cfg = ScriptConfig::default();
    assert!(errors.len() <= cfg.max_errors + 1, "{} 条", errors.len());
    assert!(total <= cfg.max_error_bytes + 256, "{total} 字节");
    assert!(
        errors.last().unwrap().contains("丢弃"),
        "{:?}",
        errors.last()
    );
    // 监听器报错不打断后续监听器。
    let last = sess
        .eval_script("document.body.getAttribute('data-last')")
        .unwrap();
    assert_eq!(last, "ran");
    // 取走后额度重置：再次报错仍然能记录。
    sess.eval_script("setTimeout(function () { throw new Error('again'); }, 0); 1")
        .unwrap();
    sess.settle_timers().unwrap();
    let errors = sess.take_script_errors().unwrap();
    assert!(errors.iter().any(|e| e.contains("again")), "{errors:?}");
}

#[test]
fn quota_pending_timers_is_catchable() {
    // 2 万次原生调用：debug 构建、并行负载下可能超过默认 2 s 墙钟，放宽墙钟（本测试不测时间）。
    let mut sess = ScriptSession::new(
        "<!DOCTYPE html><html><body><div id=a></div></body></html>",
        quick_config(60_000),
    )
    .unwrap();
    let r = sess
        .eval_script(
            "var r = 'ok'; try { for (var i = 0; i < 20000; i++) setTimeout(function () {}, 1000); }\
             catch (err) { r = err.name + ':' + i; } r",
        )
        .unwrap();
    assert_eq!(
        r,
        format!("QuotaExceededError:{}", ScriptConfig::default().max_timers)
    );
}

#[test]
fn replaced_text_nodes_are_reclaimed() {
    // 原探针：反复写 textContent，修复前每次新建文本节点不回收，20 万次后撞节点配额。
    let mut sess = ScriptSession::new(
        "<html><body><div id=c></div></body></html>",
        quick_config(60_000),
    )
    .unwrap();
    let before = sess.with_dom(|d| d.nodes.len()).unwrap();
    let r = sess
        .eval_script(
            "var c = document.getElementById('c');\
             for (var i = 0; i < 300000; i++) c.textContent = String(i); c.textContent",
        )
        .unwrap();
    assert_eq!(r, "299999");
    let after = sess.with_dom(|d| d.nodes.len()).unwrap();
    assert!(after <= before + 2, "节点槽 {before} → {after}");
    // 脚本拿到过包装对象的节点不回收：旧引用仍然可用、不会被复用成别的节点。
    let r = sess
        .eval_script(
            "c.textContent = 'old'; var t = c.firstChild; c.textContent = 'new';\
             c.innerHTML = '<b>x</b>'; c.textContent = 'z';\
             t.data + '|' + (t.parentNode === null) + '|' + c.textContent",
        )
        .unwrap();
    assert_eq!(r, "old|true|z");
}

/// 原探针：这些操作在 QuickJS 的 C 内建 / Rust 原生代码里长时间不经过中断轮询点。
/// 修复后它们按墙钟上限中断，drop 会话后工作线程立即退出。
#[test]
fn uninterruptible_builtins_respect_deadline_and_worker_exits() {
    let cases = [
        "Array.prototype.indexOf.call({length: 2 ** 53 - 1}, 1)",
        "Array.prototype.lastIndexOf.call({length: 2 ** 53 - 1}, 1)",
        "Array.prototype.includes.call({length: 2 ** 53 - 1}, 1)",
        "Array.prototype.join.call({length: 2 ** 53 - 1}, '')",
        "Array.prototype.copyWithin.call({length: 2 ** 53 - 1}, 0, 1)",
        "Array.prototype.fill.call({length: 2 ** 53 - 1}, 0)",
        "Array.prototype.reverse.call({length: 2 ** 53 - 1})",
        "Array.prototype.forEach.call({length: 2 ** 53 - 1}, function () {})",
        "Array.prototype.reduce.call({length: 2 ** 53 - 1}, function (a) { return a; }, 0)",
        "var a = []; a.length = 2 ** 32 - 1; a.indexOf(1)",
        "var a = []; a.length = 2 ** 32 - 1; a.lastIndexOf(1)",
        "var a = []; a.length = 2 ** 32 - 1; a.every(function () { return true; })",
        "var a = []; a.length = 2 ** 32 - 1; a.sort()",
        "var a = []; a.length = 2 ** 32 - 1; [a].flat().length",
        "var a = []; a.length = 2 ** 32 - 1; [].concat(a).length",
        "var a = []; a.length = 2 ** 32 - 1; [1].flatMap(function () { return a; }).length",
        "var h = 'a'.repeat(1 << 24), n = 'a'.repeat(1 << 22) + 'b'; h.indexOf(n)",
        "var h = 'a'.repeat(1 << 24), n = 'b' + 'a'.repeat(1 << 22); h.lastIndexOf(n)",
        "var h = 'a'.repeat(1 << 24), n = 'a'.repeat(1 << 22) + 'b'; for (;;) h.split(n)",
        "var u = new Uint8Array(4e7); for (;;) u.sort()",
    ];
    for code in cases {
        let mut sess = ScriptSession::new("<html><body></body></html>", quick_config(300)).unwrap();
        let start = Instant::now();
        let r = sess.eval_script(code);
        let elapsed = start.elapsed();
        assert!(r.is_err(), "{code} 应当超时：{r:?}");
        assert!(elapsed < Duration::from_secs(2), "{code} 用时 {elapsed:?}");
        assert_worker_exits(sess, Duration::from_secs(2));
    }
}

#[test]
fn backtracking_selector_is_polynomial() {
    // 原探针：200 层 div 链，后代组合子无记忆回溯是指数级。
    let html = format!(
        "<html><body>{}<p></p>{}</body></html>",
        "<div>".repeat(200),
        "</div>".repeat(200)
    );
    // 只测「多项式」：无记忆回溯要试 C(200, 25) 级的组合，任何秒级上限都区分得开。墙钟给宽，
    // 免得 CI 负载高时 debug 构建在 300 ms 的调用上限内跑不完而误报。
    let mut sess = ScriptSession::new(&html, quick_config(10_000)).unwrap();
    let start = Instant::now();
    let r = sess
        .eval_script(
            "[document.querySelectorAll('q ' + 'div '.repeat(25) + 'p').length,\
              document.querySelectorAll('div '.repeat(25) + 'p').length,\
              document.querySelectorAll('div ~ '.repeat(10) + 'p').length,\
              document.querySelector('body > ' + 'div > '.repeat(200) + 'p').tagName].join()",
        )
        .unwrap();
    assert_eq!(r, "0,1,0,P");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    assert_worker_exits(sess, Duration::from_secs(2));
}

#[test]
fn inner_html_limits_apply_while_parsing() {
    // 原探针：10 万层未闭合标签，修复前 html5ever 先整棵建完才检查深度。
    let mut sess = ScriptSession::new("<html><body></body></html>", quick_config(300)).unwrap();
    let start = Instant::now();
    let r = sess
        .eval_script(
            "try { document.body.innerHTML = '<div>'.repeat(100000); 'ok' }\
             catch (e) { e.name + ':' + document.body.childNodes.length }",
        )
        .unwrap();
    assert_eq!(r, "QuotaExceededError:0");
    assert!(
        start.elapsed() < Duration::from_millis(300),
        "{:?}",
        start.elapsed()
    );
    // 节点数超限同样在解析途中截停，不先建出整棵树。
    let mut sess = ScriptSession::new("<html><body></body></html>", quick_config(5000)).unwrap();
    let r = sess
        .eval_script(
            "try { document.body.innerHTML = '<i></i>'.repeat(1000000); 'ok' }\
             catch (e) { e.name + ':' + document.body.childNodes.length }",
        )
        .unwrap();
    assert_eq!(r, "QuotaExceededError:0");
    // 深度上限按插入点的实际深度计：body 之下可用的层数相应减少。
    let max = ScriptConfig::default().max_dom_depth;
    let r = sess
        .eval_script(&format!(
            "var r = []; try {{ document.body.innerHTML = '<div>'.repeat({}); r.push('ok') }}\
             catch (e) {{ r.push(e.name) }}\
             try {{ document.body.innerHTML = '<div>'.repeat({}); r.push('ok') }}\
             catch (e) {{ r.push(e.name) }} r.join()",
            max - 2,
            max - 1
        ))
        .unwrap();
    assert_eq!(r, "ok,QuotaExceededError");
    assert_worker_exits(sess, Duration::from_secs(2));
}

#[test]
fn guarded_builtins_keep_semantics() {
    let mut sess = ScriptSession::new("<html><body></body></html>", quick_config(30_000)).unwrap();
    let checks: Vec<(&str, &str)> = vec![
        // 类数组对象走转发 Proxy，结果与原生一致。
        (
            "Array.prototype.indexOf.call({length: 3, 0: 'a', 1: 'b', 2: 'c'}, 'c')",
            "2",
        ),
        ("Array.prototype.includes.call({length: 2, 1: NaN}, NaN)", "true"),
        (
            "var o = {length: 3, 0: 1, 1: 2, 2: 3}; Array.prototype.reverse.call(o) === o && o[0]",
            "3",
        ),
        (
            "Array.prototype.map.call({length: 3, 0: 1, 1: 2, 2: 3}, function (x) { return x * 2; }).join()",
            "2,4,6",
        ),
        ("Array.prototype.join.call({length: 3, 0: 'x', 2: 'z'}, '-')", "x--z"),
        ("[1, [2, [3, [4]]]].flat(Infinity).join()", "1,2,3,4"),
        (
            "[1, 2].flatMap(function (x) { return [x, [x * 10]]; }).length",
            "4",
        ),
        (
            "[1].concat([2], 3, {length: 1, 0: 4, [Symbol.isConcatSpreadable]: true}).join()",
            "1,2,3,4",
        ),
        (
            "var b = [9]; b[Symbol.isConcatSpreadable] = false; [].concat(b).length",
            "1",
        ),
        (
            "class A extends Array {}; new A(1, 2).concat([3]) instanceof A",
            "true",
        ),
        (
            "var s = []; for (var i = 0; i < 40000; i++) s.push(String(40000 - i)); s.sort(); s[0] + ',' + s[39999]",
            "1,9999",
        ),
        (
            "var t = []; for (var i = 0; i < 40000; i++) t.push(i % 7); t.push(undefined); t.toSorted().slice(-2).join('|')",
            "6|",
        ),
        (
            "Array.prototype.indexOf.name + Array.prototype.indexOf.length + Array.prototype.concat.length",
            "indexOf11",
        ),
        // 估算代价超过 C 排序预算的无比较器排序改走 JS 比较器，结果一致。
        (
            "var w = []; for (var i = 0; i < 5000; i++) w.push(String(5000 - i).padStart(4000, '0'));\
             w.sort(); w[0].slice(-4) + ',' + w[4999].slice(-4)",
            "0001,5000",
        ),
        (
            "[{toString: function () { return 'b'; }}, 'a', undefined, , 'c'].sort().map(String).join()",
            "a,b,c,undefined,",
        ),
        ("try { 'abc'.includes(/a/); 'no' } catch (e) { e.name }", "TypeError"),
        ("'a,b,,c'.split(',', 3).join('|')", "a|b|"),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }

    // 长字符串搜索（剩余长度 × 模式长度超过 C 实现的预算）走 KMP：结果与 Rust 标准库算出的一致。
    let h1 = format!("{}abc{}", "ab".repeat(1 << 17), "ab".repeat(1 << 17));
    let n1 = format!("{}c", "ab".repeat(100));
    let at = h1.find(&n1).unwrap();
    let r = sess
        .eval_script(&format!(
            "var h = 'ab'.repeat(1 << 17) + 'abc' + 'ab'.repeat(1 << 17); var n = 'ab'.repeat(100) + 'c';\
             [h.indexOf(n), h.lastIndexOf(n), h.includes(n), h.indexOf(n, {}), h.lastIndexOf(n, {}),\
              h.lastIndexOf(n, {at})].join()",
            at + 1,
            at - 1
        ))
        .unwrap();
    assert_eq!(r, format!("{at},{at},true,-1,-1,{at}"));

    let h2 = "xy".repeat(1 << 17);
    let n2 = format!("y{}", "xy".repeat(128));
    let count = h2.matches(&n2).count();
    let first = h2.find(&n2).unwrap();
    let split3 = h2.split(&n2).take(3).collect::<Vec<_>>().join("|").len();
    let mut by_fn = String::new();
    let mut last = 0;
    for (p, m) in h2.match_indices(&n2) {
        by_fn.push_str(&h2[last..p]);
        by_fn.push_str(&format!("{p};"));
        last = p + m.len();
    }
    by_fn.push_str(&h2[last..]);
    let r = sess
        .eval_script(
            "var h = 'xy'.repeat(1 << 17); var n = 'y' + 'xy'.repeat(128);\
             [h.split(n).length, h.replace(n, '#').indexOf('#'), h.replaceAll(n, '<$&>').length,\
              h.split(n, 3).join('|').length,\
              h.replaceAll(n, function (m, p) { return p + ';'; }).length].join()",
        )
        .unwrap();
    assert_eq!(
        r,
        format!(
            "{},{first},{},{split3},{}",
            count + 1,
            h2.len() + 2 * count,
            by_fn.len()
        )
    );

    let r = sess
        .eval_script(
            "var h = 'q' + 'a'.repeat(1 << 18) + 'q'; var n = 'a'.repeat(256) + 'q';\
             var p = h.length - n.length; var pre = h.slice(0, p);\
             h.replace(n, '[$`|$\\'|$$|$1]') === pre + '[' + pre + '||$|$1]'",
        )
        .unwrap();
    assert_eq!(r, "true");
}

#[test]
fn stack_trace_callsites_never_reach_shim_internals() {
    // 原探针：Error.prepareStackTrace 的 CallSite.getFunction() 能拿到 fireLoad / invokeTimer /
    // invokeTargetListeners / dispatchEvent 并调用它们（重新触发 load、提前执行定时器）。
    let html = "<html><body><button id=b></button><script>\
        window.leaked = [];\
        window.hookCalls = 0;\
        window.stacks = [];\
        Error.prepareStackTrace = function (err, sites) {\
          window.hookCalls++;\
          for (var i = 0; i < sites.length; i++) {\
            var f = sites[i].getFunction && sites[i].getFunction();\
            if (typeof f === 'function') window.leaked.push(f.name || '?');\
          }\
          return 'hooked';\
        };\
        function probe() { var e = new Error('x'); window.stacks.push(typeof e.stack, e.stack === 'hooked'); }\
        window.addEventListener('load', probe);\
        document.getElementById('b').addEventListener('click', probe);\
        setTimeout(probe, 0);\
        </script></body></html>";
    let mut sess = ScriptSession::new(html, ScriptConfig::default()).unwrap();
    sess.run_document_scripts().unwrap();
    sess.click("#b").unwrap();
    sess.settle_timers().unwrap();
    let r = sess
        .eval_script(
            "probe(); [window.hookCalls, window.leaked.length, window.stacks.join()].join('|')",
        )
        .unwrap();
    assert_eq!(r, "0|0|string,false,string,false,string,false,string,false");
}

#[test]
fn date_parsing_is_host_timezone_independent() {
    let mut sess = body_session();
    let checks = [
        ("Date.parse('2020-01-01 00:00 PST') === Date.UTC(2020, 0, 1, 8)", "true"),
        ("Date.parse('2020-07-01 00:00 PDT') === Date.UTC(2020, 6, 1, 7)", "true"),
        ("Date.parse('Jan 1, 2020 10:30 EST') === Date.UTC(2020, 0, 1, 15, 30)", "true"),
        ("Date.parse('Wed, 01 Jan 2020 00:00:00 CEST') === Date.UTC(2019, 11, 31, 22)", "true"),
        ("Date.parse('Wed, 01 Jan 2020 00:00:00 GMT+0530') === Date.UTC(2019, 11, 31, 18, 30)", "true"),
        ("Date.parse('2020-01-01T00:00:00') === Date.UTC(2020, 0, 1)", "true"),
        ("Date.parse('2020-01-01') === Date.UTC(2020, 0, 1)", "true"),
        ("Date.parse('2020-01-01T12:00:00.5-02:00') === Date.UTC(2020, 0, 1, 14, 0, 0, 500)", "true"),
        ("Date.parse('+002020-02-29T00:00Z') === Date.UTC(2020, 1, 29)", "true"),
        ("Date.parse('12/25/1999 11:00 PM') === Date.UTC(1999, 11, 25, 23)", "true"),
        ("Date.parse('0099-01-01T00:00Z')", "-59042995200000"),
        ("[Date.parse('2020-13-01'), Date.parse('nonsense'), Date.parse('2020-01-01T25:00')].join()", "NaN,NaN,NaN"),
        ("new Date('2020-01-01 00:00 PST').toISOString()", "2020-01-01T08:00:00.000Z"),
    ];
    for (code, want) in checks {
        assert_eq!(sess.eval_script(code).unwrap(), want, "{code}");
    }
}

#[test]
fn date_set_year_uses_utc() {
    let mut sess = body_session();
    let r = sess
        .eval_script(
            "var d = new Date(Date.UTC(2020, 5, 15, 23, 30));\
             var r = [d.setYear(99) === Date.UTC(1999, 5, 15, 23, 30), d.getUTCFullYear()];\
             d.setYear(2005); r.push(d.getUTCFullYear(), d.getUTCHours());\
             var n = new Date(NaN); n.setYear(2001); r.push(n.toISOString());\
             r.push(isNaN(d.setYear('x')));\
             r.join()",
        )
        .unwrap();
    assert_eq!(r, "true,1999,2005,23,2001-01-01T00:00:00.000Z,true");
}
