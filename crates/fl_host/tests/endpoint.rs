use fl_host::{
    endpoint::{Endpoint, PROTOCOL},
    Error,
};
use serde_json::{json, Value};
use std::path::Path;
fn call(host: &mut Endpoint, request: Value) -> Result<fl_host::endpoint::Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
}
fn settings(size: u32, mode: &str) -> Value {
    json!({"width":320,"height":380,"dpr":1,"font_size":size,"writing_mode":mode,"theme":"light"})
}
#[test]
fn load_reflow_hit_and_search_on_the_same_session() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut host = Endpoint::new(&dir).unwrap();
    let html = r#"<!doctype html><html data-fl-flow="neutral"><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese);margin:0}</style><p>東京へ。東京へ。</p><p>続き</p>"#;
    let a = call(
        &mut host,
        json!({"op":"load","html":html,"view":settings(16,"horizontal-tb")}),
    )
    .unwrap();
    assert!(a.png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let v = json!({"document":a.metadata["document"],"revision":0});
    assert_eq!(a.metadata["semantics"][0]["label"], "東京へ。東京へ。");
    let mark = call(&mut host, json!({"op":"search","version":v,"query":"東京"})).unwrap();
    assert!(mark.png.is_empty());
    assert_eq!(mark.metadata["matches"], 2);
    assert_eq!(mark.metadata["overlay"].as_array().unwrap().len(), 6);
    let split = call(&mut host, json!({"op":"search","version":v,"query":"。続"})).unwrap();
    assert_eq!(split.metadata["matches"], 0);
    let r = &mark.metadata["overlay"][1]["rect"];
    let hit=call(&mut host,json!({"op":"hit","version":v,"x":r["x"].as_f64().unwrap()+2.,"y":r["y"].as_f64().unwrap()+3.})).unwrap();
    assert_eq!(hit.metadata["caret"]["offset"], 0);
    assert_eq!(hit.metadata["matches"], 1);
    let b = call(
        &mut host,
        json!({"op":"reflow","version":v,"view":settings(22,"vertical-rl")}),
    )
    .unwrap();
    assert_ne!(a.png, b.png);
    assert_eq!(a.metadata["document"], b.metadata["document"]);
    assert_eq!(b.metadata["revision"], 1);
    assert_eq!(
        call(&mut host, json!({"op":"frame","version":v})).err(),
        Some(Error::Stale)
    );
    let new = json!({"document":a.metadata["document"],"revision":1});
    let mut large = settings(22, "vertical-rl");
    large["width"] = json!(120000);
    assert_eq!(
        call(&mut host, json!({"op":"reflow","version":new,"view":large})).err(),
        Some(Error::InvalidView)
    );
    assert_eq!(
        call(&mut host, json!({"op":"frame","version":new}))
            .unwrap()
            .png,
        b.png
    );
    call(&mut host, json!({"op":"close"})).unwrap();
    assert_eq!(
        call(&mut host, json!({"op":"frame","version":new})).err(),
        Some(Error::Closed)
    );
}

#[test]
fn reject_unsupported_protocol_and_root_override() {
    let mut host = Endpoint::new(Path::new(".")).unwrap();
    assert_eq!(
        host.dispatch(0, b"{}").err(),
        Some(Error::UnsupportedVersion)
    );
    assert_eq!(
        host.dispatch(PROTOCOL, b"{").err(),
        Some(Error::InvalidRequest)
    );
    assert_eq!(
        call(
            &mut host,
            json!({"op":"load","html":"","root":"..","view":settings(20,"vertical-rl")})
        )
        .err(),
        Some(Error::InvalidRequest)
    );
}

#[test]
fn scrolling_updates_geometry_pixels_and_rejects_stale_coordinates() {
    let mut host = Endpoint::new(Path::new(".")).unwrap();
    let html = r#"<!doctype html><style>body{margin:0}div{height:600px;background:red}section{height:180px;background:green}</style><div></div><section></section>"#;
    let first = call(
        &mut host,
        json!({"op":"load","html":html,"view":settings(16,"horizontal-tb")}),
    )
    .unwrap();
    let v = json!({"document":first.metadata["document"],"revision":0});
    let bottom = call(
        &mut host,
        json!({"op":"scroll","version":v,"x":0,"y":99999}),
    )
    .unwrap();
    assert_eq!(bottom.metadata["scroll"], json!([0., 400.]));
    assert_ne!(bottom.png, first.png);
    assert_eq!(bottom.metadata["revision"], 1);
    assert_eq!(
        call(&mut host, json!({"op":"scroll","version":v,"x":0,"y":0})).err(),
        Some(Error::Stale)
    );
    let next = json!({"document":v["document"],"revision":1});
    let top = call(&mut host, json!({"op":"scroll","version":next,"x":0,"y":0})).unwrap();
    assert_eq!(top.png, first.png);
}

#[test]
fn interactive_click_renders_then_delivers_one_action() {
    struct NoFiles;
    impl fl_host::ResourceProvider for NoFiles {
        fn read(&self, _: fl_host::ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
            None
        }
    }
    let html = r#"<!doctype html><style>body{margin:0}#tap{display:block;width:100px;height:80px;background:red}</style>
    <div id=tap></div><script>
    const tap=document.getElementById('tap');
    tap.onclick=()=>{tap.style.background='green';new Audio('sound://lamp').play();location.href='entry://ignored'};
    </script>"#;
    let load = json!({"op":"load_interactive","html":html,"view":settings(16,"horizontal-tb")});
    let mut disabled = Endpoint::package(std::sync::Arc::new(NoFiles));
    assert!(matches!(
        call(&mut disabled, load.clone()),
        Err(Error::InvalidRequest)
    ));
    let mut host = Endpoint::interactive(std::sync::Arc::new(NoFiles));
    let initial = call(&mut host, load).unwrap();
    let v = json!({"document":initial.metadata["document"],"revision":0});
    let click = json!({"op":"activate","version":v,"x":24,"y":36});
    assert!(matches!(
        call(
            &mut host,
            json!({"op":"activate","version":v,"x":-1,"y":36})
        ),
        Err(Error::InvalidPoint)
    ));
    let reply = call(&mut host, click.clone()).unwrap();
    assert_ne!(initial.png, reply.png);
    assert_eq!(reply.metadata["revision"], 1);
    assert_eq!(
        reply.metadata["action"],
        json!({"kind":"sound","target":"lamp"})
    );
    assert!(matches!(call(&mut host, click), Err(Error::Stale)));
    let normal = call(
        &mut host,
        json!({"op":"load","html":html,"view":settings(16,"horizontal-tb")}),
    )
    .unwrap();
    let version = json!({"document":normal.metadata["document"],"revision":0});
    assert!(matches!(
        call(
            &mut host,
            json!({"op":"activate","version":version,"x":24,"y":36})
        ),
        Err(Error::InvalidRequest)
    ));
}

#[test]
fn interactive_script_is_package_scoped_and_failed_replacement_keeps_clicks() {
    struct Assets;
    impl fl_host::ResourceProvider for Assets {
        fn read(&self, kind: fl_host::ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
            assert_eq!(kind, fl_host::ResourceKind::Script);
            assert_eq!(key, "js/one.js");
            Some(
                b"document.getElementById('tap').onclick=()=>{location.href='entry://checked'}"
                    .to_vec(),
            )
        }
    }
    let mut host = Endpoint::interactive(std::sync::Arc::new(Assets));
    let settings = settings(16, "horizontal-tb");
    let init=call(&mut host,json!({"op":"load_interactive","html":"<!doctype html><body style='margin:0'><div id=tap style='width:50px;height:50px'></div><script src='js/one.js?v'></script>","view":settings})).unwrap();
    let v = json!({"document":init.metadata["document"],"revision":0});
    for html in [
        "<script src='../bad.js'></script>",
        "<script src='https://example.org'></script>",
        "<script>throw Error('private')</script>",
    ] {
        assert!(matches!(
            call(
                &mut host,
                json!({"op":"load_interactive","html":html,"view":settings})
            ),
            Err(Error::Render(_))
        ));
    }
    let reply = call(
        &mut host,
        json!({"op":"activate","version":v,"x":12,"y":12}),
    )
    .unwrap();
    assert_eq!(
        reply.metadata["action"],
        json!({"kind":"entry","target":"checked"})
    );
    call(&mut host, json!({"op":"close"})).unwrap();
    assert!(matches!(
        call(
            &mut host,
            json!({"op":"load_interactive","html":"<p>A</p>","view":settings})
        ),
        Err(Error::Closed)
    ));
}

const FONT: &str = "<style>@font-face{font-family:A;src:url(ahem.woff)}body{font-family:A}</style>";
struct TestFonts;
impl fl_host::ResourceProvider for TestFonts {
    fn read(&self, _: fl_host::ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        (key == "ahem.woff")
            .then(|| include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
    }
}
#[test]
fn resilient_load_keeps_text_and_only_reports_counts() {
    let mut host = Endpoint::package(std::sync::Arc::new(TestFonts));
    let load = |body: &str, scripts: bool| json!({"op":"load_resilient","scripts":scripts,"html":body.replace("<!doctype html>",&format!("<!doctype html>{FONT}")),"view":settings(16,"horizontal-tb")});
    let clean = "<!doctype html><body><my-word>Visible</my-word>";
    let html = r#"<!doctype html><link rel=stylesheet href="private.css"><link rel=stylesheet href="https://invalid.example/private">
    <style>@private-rule{} my-word:private-selector{display:none} my-word{private-key:private-value;color:private-color}</style><body><my-word>Visible</my-word><script>throw Error("private")</script>"#;
    assert!(matches!(
        call(&mut host, load(html, true)),
        Err(Error::InvalidRequest)
    ));
    let expected = call(&mut host, load(clean, false)).unwrap();
    let page = call(&mut host, load(html, false)).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "Visible");
    assert_eq!(page.png, expected.png);
    assert_eq!(
        page.metadata["diagnostics"],
        json!({"unknown_properties":1,"unsupported_values":1,
        "unknown_at_rules":1,"rejected_selectors":1,"resource_errors":1,"permission_denied":1,
        "script_errors":null,"static_fallback":false})
    );
}

#[test]
fn script_fallback_discards_mutations_and_handlers() {
    let mut host = Endpoint::interactive(std::sync::Arc::new(TestFonts));
    let request = |script: &str| json!({"op":"load_resilient","scripts":true,"html":format!("<!doctype html>{FONT}<body><p id=p>Original</p><script>const p=document.getElementById('p');p.textContent='Changed';p.onclick=()=>p.textContent='Clicked';{script}</script>"),"view":settings(16,"horizontal-tb")});
    let good = call(&mut host, request("")).unwrap();
    assert_eq!(good.metadata["semantics"][0]["label"], "Changed");
    assert_eq!(good.metadata["diagnostics"]["script_errors"], 0);
    let page = call(&mut host, request("throw Error('secret')")).unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "Original");
    let diag = &page.metadata["diagnostics"];
    assert_eq!(diag["script_errors"], 1);
    assert_eq!(diag["static_fallback"], true);
    assert!(!diag.to_string().contains("secret"));
    let v = json!({"document":page.metadata["document"],"revision":0});
    assert!(matches!(
        call(
            &mut host,
            json!({"op":"activate","version":v,"x":12,"y":20})
        ),
        Err(Error::InvalidRequest)
    ));
    assert_eq!(
        call(&mut host, json!({"op":"frame","version":v}))
            .unwrap()
            .png,
        page.png
    );
}

#[test]
fn broken_image_does_not_abort_resilient_load() {
    let mut host = Endpoint::package(std::sync::Arc::new(TestFonts));
    for url in ["data:image/svg+xml,broken", "data:image/png;base64,AA=="] {
        let html =
            format!("<!doctype html>{FONT}<p>Still here</p><img width=40 height=40 src='{url}'>");
        let page=call(&mut host,json!({"op":"load_resilient","scripts":false,"html":html,"view":settings(16,"horizontal-tb")})).unwrap();
        assert_eq!(page.metadata["semantics"][0]["label"], "Still here");
        assert!(
            page.metadata["diagnostics"]["resource_errors"]
                .as_u64()
                .unwrap()
                > 0
        );
    }
}

#[test]
fn dynamic_script_preloads_are_bounded_and_document_scoped() {
    use std::sync::{Arc, Mutex};
    #[derive(Default)]
    struct Assets(Mutex<Vec<String>>);
    impl fl_host::ResourceProvider for Assets {
        fn read(&self, kind: fl_host::ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
            assert_eq!(kind, fl_host::ResourceKind::Script);
            self.0.lock().unwrap().push(key.into());
            match key {
                "lib.js" => Some(b"document.body.style.background='green'".to_vec()),
                "unused.js" => Some(b"throw Error('not inserted')".to_vec()),
                "invalid.js" => Some(vec![0xff]),
                _ => None,
            }
        }
    }
    let assets = Arc::new(Assets::default());
    let mut host = Endpoint::interactive(assets.clone());
    let view = settings(16, "horizontal-tb");
    let html = r#"<!doctype html><body><script>
    const s=document.createElement('script');s.src='lib.js?v';document.head.appendChild(s)
    </script>"#;
    let request = |preloads: Value| json!({"op":"load_interactive","html":html,"view":view,"script_preloads":preloads});
    let page = call(
        &mut host,
        request(json!(["lib.js?v", "lib.js?v", "unused.js"])),
    )
    .unwrap();
    assert_eq!(*assets.0.lock().unwrap(), ["lib.js", "unused.js"]);
    let expected = call(
        &mut host,
        json!({"op":"load","html":"<!doctype html><body style='background:green'>","view":view}),
    )
    .unwrap();
    assert_eq!(page.png, expected.png);
    assert!(matches!(
        call(&mut host, request(json!([]))),
        Err(Error::Render(_))
    ));
    assert!(matches!(
        call(
            &mut host,
            request(json!(["../lib.js", "https://invalid.example/lib.js"]))
        ),
        Err(Error::Render(_))
    ));
    assert!(matches!(
        call(&mut host, request(json!(vec!["lib.js"; 33]))),
        Err(Error::InvalidRequest)
    ));
    let mut overflow = request(json!((0..32)
        .map(|i| format!("{i}.js"))
        .collect::<Vec<_>>()));
    overflow["html"] = json!("<script src='one.js'></script>");
    assert!(matches!(
        call(&mut host, overflow),
        Err(Error::InvalidRequest)
    ));
    let mut disabled = request(json!(["lib.js?v"]));
    disabled["op"] = json!("load_resilient");
    disabled["scripts"] = json!(false);
    assert!(matches!(
        call(&mut host, disabled),
        Err(Error::InvalidRequest)
    ));
    assert_eq!(assets.0.lock().unwrap().len(), 2);
    let bad=call(&mut host,json!({"op":"load_resilient","html":"<script src='invalid.js'></script>","scripts":true,"view":view})).unwrap();
    assert_eq!(bad.metadata["diagnostics"]["static_fallback"], true);
}

#[test]
fn appended_text_keeps_its_dom_index_when_hit_after_reflow() {
    let mut host = Endpoint::interactive(std::sync::Arc::new(TestFonts));
    let html = format!(
        r#"<!doctype html>{FONT}<body style="margin:0"><div id="term" style="line-height:32px">A</div>
        <script>const term = document.getElementById("term");
        term.onclick = () => {{
          term.appendChild(document.createTextNode(""));
          term.appendChild(document.createTextNode("B"));
        }}</script>"#
    );
    let initial = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":settings(16,"horizontal-tb")}),
    )
    .unwrap();
    let mut version = json!({"document":initial.metadata["document"],"revision":0});
    let changed = call(
        &mut host,
        json!({"op":"activate","version":version,"x":4,"y":16}),
    )
    .unwrap();
    version["revision"] = changed.metadata["revision"].clone();
    for size in [16, 21] {
        if size != 16 {
            let frame = call(
                &mut host,
                json!({"op":"reflow","version":version,"view":settings(size,"horizontal-tb")}),
            )
            .unwrap();
            version["revision"] = frame.metadata["revision"].clone();
        }
        let mark = call(
            &mut host,
            json!({"op":"search","version":version,"query":"AB"}),
        )
        .unwrap();
        assert_eq!(mark.metadata["matches"], 1);
        let hit = call(
            &mut host,
            json!({"op":"hit","version":version,"x":size+2,"y":16}),
        )
        .unwrap();
        assert_eq!(
            hit.metadata["caret"],
            json!({"path":"1/0","node_index":2,"offset":0})
        );
    }
}
