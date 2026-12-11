use std::path::PathBuf;
use std::time::Instant;

use fl_script::{HostAction, ScriptConfig, ScriptSession};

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

    let mut sess = ScriptSession::new(html, ScriptConfig::default()).unwrap();
    sess.run_document_scripts().unwrap();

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
    });

    assert!(sess.click("#t1").unwrap());
    sess.with_dom(|dom| {
        let e1 = dom.get_element_by_id(dom.document, "e1").unwrap();
        assert_eq!(dom.attr(e1, "class"), Some("entry"));
        let tr = dom.query_selector(dom.document, ".tr").unwrap().unwrap();
        assert_eq!(
            dom.computed_style_map(tr)
                .get("display")
                .map(String::as_str),
            Some("none")
        );
    });

    assert!(sess.click("#t1").unwrap());
    sess.with_dom(|dom| {
        let e1 = dom.get_element_by_id(dom.document, "e1").unwrap();
        assert_eq!(dom.attr(e1, "class"), Some("entry show-tr"));
    });

    assert!(sess.click("#ref1").unwrap());
    assert!(sess.click("#aud1").unwrap());
    assert_eq!(
        sess.host_actions(),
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

    let mut sess = ScriptSession::new(html, ScriptConfig::default()).unwrap();
    sess.run_document_scripts().unwrap();
    assert!(sess.click("#inner").unwrap());
    assert!(sess.click("#blocked").unwrap());

    let log_str = sess.eval_script("log.join(',')").unwrap();
    assert_eq!(log_str, "inner,outer,timer,prevented");
    // preventDefault() 应阻止默认 entry:// 宿主跳转。
    assert!(sess.host_actions().is_empty());

    sess.with_dom(|dom| {
        let li2 = dom
            .query_selector(dom.document, "#box li:nth-child(2)")
            .unwrap()
            .unwrap();
        assert_eq!(dom.text_content(li2), "Two");
        assert_eq!(dom.attr(li2, "data-k"), Some("b"));
        assert_eq!(dom.attr(li2, "data-done"), Some("yes"));
        assert_eq!(dom.attr(li2, "style"), Some("background-color: #eef"));
        let all_lis = dom.query_selector_all(dom.document, "#box li").unwrap();
        assert_eq!(all_lis.len(), 3);
    });
}

#[test]
fn security_sandbox_blocks_network_traversal_and_infinite_loops() {
    let html = r#"<!DOCTYPE html><html><body><a id="ext" href="https://example.com/x">ext</a></body></html>"#;
    let mut sess = ScriptSession::new(
        html,
        ScriptConfig {
            loop_iteration_limit: 50_000,
            ..ScriptConfig::default()
        },
    )
    .unwrap();

    // 不暴露任何联网 API。
    let net_check = sess
        .eval_script(
            "[typeof fetch, typeof XMLHttpRequest, typeof WebSocket, typeof EventSource].join(',')",
        )
        .unwrap();
    assert_eq!(net_check, "undefined,undefined,undefined,undefined");

    // 点击外网链接不产生宿主动作。
    assert!(sess.click("#ext").unwrap());
    assert!(sess.host_actions().is_empty());

    // 死循环被运行时迭代上限及时中断。
    let err = sess.eval_script("while (true) {}").unwrap_err();
    assert!(
        err.contains("Loop") || err.contains("limit") || err.contains("JS 执行失败"),
        "应因循环上限报错：{err}"
    );

    // 拒绝加载 http/https 外链 <script src>。
    let remote_html = r#"<!DOCTYPE html><html><head><script src="https://evil.example/x.js"></script></head><body></body></html>"#;
    let mut remote_sess = ScriptSession::new(remote_html, ScriptConfig::default()).unwrap();
    let remote_err = remote_sess.run_document_scripts().unwrap_err();
    assert!(remote_err.contains("拒绝联网"));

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

    let ok_html = r#"<!DOCTYPE html><html><body><script src="ok.js"></script></body></html>"#;
    let mut ok_sess = ScriptSession::new(
        ok_html,
        ScriptConfig {
            base_dir: Some(sub.clone()),
            allowed_script_root: Some(sub.clone()),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    ok_sess.run_document_scripts().unwrap();
    ok_sess.with_dom(|dom| {
        let body = dom.body().unwrap();
        assert_eq!(dom.attr(body, "data-loaded"), Some("1"));
    });

    let esc_html =
        r#"<!DOCTYPE html><html><body><script src="../outside.js"></script></body></html>"#;
    let mut esc_sess = ScriptSession::new(
        esc_html,
        ScriptConfig {
            base_dir: Some(sub.clone()),
            allowed_script_root: Some(sub),
            ..ScriptConfig::default()
        },
    )
    .unwrap();
    let esc_err = esc_sess.run_document_scripts().unwrap_err();
    assert!(esc_err.contains("越界路径"));

    let _ = std::fs::remove_dir_all(&tmp);
}

/// 当通过环境变量 `FL_TEST_JQUERY_DIR` 提供真实上游 jQuery 3.7.1（slim / full）时，
/// 运行端到端加载、DOM 查询修改、`.toggle()` 与 `.fadeIn(200)` 虚拟时钟动画结算实测。
#[test]
fn real_jquery_3_7_1_runs_in_boa_dom_subset_when_provided() {
    let Some(dir) = std::env::var_os("FL_TEST_JQUERY_DIR").map(PathBuf::from) else {
        return;
    };

    for (label, test_anim) in [
        ("jquery-3.7.1.slim.min.js", false),
        ("jquery-3.7.1.min.js", true),
    ] {
        let path = dir.join(label);
        if !path.exists() {
            continue;
        }
        let jq_code = std::fs::read_to_string(&path).unwrap();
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
</div>
</body>
</html>"#;

        let t0 = Instant::now();
        let mut sess = ScriptSession::new(html, ScriptConfig::default()).unwrap();
        let t_init = t0.elapsed();

        let t1 = Instant::now();
        sess.eval_script(&jq_code).unwrap();
        let t_jq = t1.elapsed();

        let t2 = Instant::now();
        sess.eval_script(
            r#"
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
            });
            "#,
        )
        .unwrap();
        sess.run_document_scripts().unwrap();
        let t_ready = t2.elapsed();

        sess.with_dom(|dom| {
            let btn = dom.get_element_by_id(dom.document, "btn").unwrap();
            assert_eq!(dom.attr(btn, "class"), Some("ready"));
            assert_eq!(dom.attr(btn, "data-wired"), Some("1"));
            assert_eq!(dom.attr(btn, "style"), Some("padding-left: 6px"));
        });

        let t3 = Instant::now();
        assert!(sess.click("#btn").unwrap());
        let t_click = t3.elapsed();

        sess.with_dom(|dom| {
            let btn = dom.get_element_by_id(dom.document, "btn").unwrap();
            assert_eq!(dom.attr(btn, "class"), Some("ready active"));
            let panel = dom.get_element_by_id(dom.document, "panel").unwrap();
            assert_eq!(
                dom.computed_style_map(panel)
                    .get("display")
                    .map(String::as_str),
                Some("block")
            );
        });

        assert!(sess.click("#btn").unwrap());
        sess.with_dom(|dom| {
            let panel = dom.get_element_by_id(dom.document, "panel").unwrap();
            assert_eq!(
                dom.computed_style_map(panel)
                    .get("display")
                    .map(String::as_str),
                Some("none")
            );
        });

        if test_anim {
            assert!(sess.click("#anim-btn").unwrap());
            sess.with_dom(|dom| {
                let note = dom.get_element_by_id(dom.document, "note").unwrap();
                assert_eq!(
                    dom.computed_style_map(note)
                        .get("display")
                        .map(String::as_str),
                    Some("block")
                );
            });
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
