//! 跑真实仓库条目与声明的交互，校验节点状态。几何、像素另交给引擎严格比对。
use fl_script::{ScriptConfig, ScriptSession};

const ENTRY: &str = include_str!("../../../conformance/corpus/dict/mdx/jquery-entry.html");
const JQUERY: &str =
    include_str!("../../../conformance/corpus/dict/mdx/vendor/jquery-3.7.1.min.js");

fn load() -> ScriptSession {
    let cfg = ScriptConfig {
        script_sources: Some([("vendor/jquery-3.7.1.min.js".to_owned(), JQUERY.to_owned())].into()),
        ..Default::default()
    };
    let mut s = ScriptSession::new(ENTRY, cfg).unwrap();
    let report = s.run_document_scripts().unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    s
}

#[test]
fn jquery_load_and_steps() {
    for (step, expected) in [
        (0, None),
        (1, None),
        (2, Some("expanded")),
        (3, Some("collapsed")),
    ] {
        let mut s = load();
        s.run_steps(step).unwrap();
        s.with_dom(|dom| {
            let id = |selector| dom.query_selector(dom.document, selector).unwrap().unwrap();
            assert!(dom
                .attr(id("#entry-compass"), "class")
                .unwrap()
                .contains("jq-ready"));
            assert_eq!(dom.attr(id("li"), "data-sense"), Some("1"));
            assert_eq!(
                dom.attr(id("#usage-note"), "data-anim-state"),
                expected,
                "步骤 {step}，样式 {:?}",
                dom.attr(id("#usage-note"), "style")
            );
            assert_eq!(
                dom.computed_style_map(id(".tr")).get("display").unwrap(),
                if step == 0 { "inline" } else { "none" }
            );
        })
        .unwrap();
        assert!(s.host_actions().unwrap().is_empty());
    }
    assert!(load().run_steps(4).is_err());
}

#[test]
fn offline_sources_are_exact_and_bounded() {
    let html = r#"<script src="ok.js"></script><script src="ok.js?v=1"></script><script src="other.js"></script>"#;
    let cfg = ScriptConfig {
        script_sources: Some([("ok.js".to_owned(), "window.loaded = true;".to_owned())].into()),
        ..Default::default()
    };
    let mut s = ScriptSession::new(html, cfg.clone()).unwrap();
    let report = s.run_document_scripts().unwrap();
    assert_eq!(report.errors.len(), 2);
    assert_eq!(s.eval_script("window.loaded").unwrap(), "true");
    let mut s = ScriptSession::new(
        html,
        ScriptConfig {
            max_script_bytes: 1,
            ..cfg
        },
    )
    .unwrap();
    assert_eq!(s.run_document_scripts().unwrap().errors.len(), 3);
}

#[test]
fn steps_are_validated_and_replayed_without_user_activation() {
    let html = r##"<input id='name'><details id='d'></details><a href='entry://x' id='link'>x</a>
    <script type='application/fl-steps'>[{"focus":"#name"},{"set_value":"#name","value":"中文 ' 4"}]</script>
    <script type='application/fl-steps'>[{"toggle_details":"#d"},{"click":"#link"}]</script>
    <script>
    var log=[];
    document.getElementById('name').addEventListener('focus',function(){log.push(document.activeElement.id)});
    document.addEventListener('input',e=>log.push(e.target.value));
    document.addEventListener('change',()=>log.push('changed'));
    document.getElementById('d').addEventListener('toggle',e=>log.push(String(e.target.open)));
    </script>"##;
    let mut s = ScriptSession::new(html, Default::default()).unwrap();
    assert!(s.run_document_scripts().unwrap().errors.is_empty());
    assert_eq!(s.step_count().unwrap(), 4);
    s.run_steps(4).unwrap();
    assert_eq!(
        s.eval_script("log.join(',')").unwrap(),
        "name,中文 ' 4,changed,true"
    );
    assert!(s.take_host_actions().unwrap().is_empty());
    assert!(s.click("#link").unwrap());
    assert_eq!(s.take_host_actions().unwrap().len(), 1);
}

#[test]
fn steps_refuse_malformed_or_missing_targets_and_report_errors() {
    for block in [
        r#"[{"click":"a","extra":0}]"#,
        r#"[{"focus":""}]"#,
        r#"[{"click":"missing"}]"#,
        r#"[{"toggle_details":"a"}]"#,
        r#"[{"set_value":"a"}]"#,
        r#"[{"set_value":"a","value":"ok"}]"#,
        r#"[{"click":"a"}]"#,
    ] {
        let html = format!(
            r#"<a>x</a><script>document.querySelector('a').addEventListener('click',()=>{{throw Error('x')}});</script><script type='application/fl-steps'>{block}</script>"#
        );
        let mut s = ScriptSession::new(&html, Default::default()).unwrap();
        assert!(s.run_document_scripts().unwrap().errors.is_empty());
        assert!(s.run_steps(1).is_err(), "{block}");
    }
}
