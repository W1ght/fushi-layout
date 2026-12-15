use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider, View,
};
use serde_json::{json, Value};
use std::sync::Arc;

struct Assets;
impl ResourceProvider for Assets {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        if kind == ResourceKind::Font && key == "a.woff" {
            return Some(include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec());
        }
        None
    }
}

fn call(host: &mut Endpoint, request: Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
}

fn view(width: usize) -> Value {
    json!({"width":width,"height":200,"dpr":1,"font_size":16,"writing_mode":"horizontal-tb","theme":"light"})
}

fn load(host: &mut Endpoint) -> Reply {
    let html = r#"<!doctype html><style>
    @font-face{font-family:A;src:url(a.woff)}
    body {margin:0;font:16px A;height:1200px}
    input{display:block;width:120px;height:32px;font-family:A}
    </style><body>
    <input id="edit"><input readonly><output id="out"></output>
    <script>
    const edit=document.getElementById('edit'), out=document.getElementById('out');
    let n=0;
    edit.oninput=()=>{out.textContent='input';location.href='sound://blocked'};
    edit.onchange=()=>{out.textContent+=' change '+edit.value;location.href='entry://blocked'};
    window.addEventListener('scroll',()=>{
      out.textContent='scroll '+(++n)+' '+window.innerWidth+' '+window.scrollY;
      location.href='entry://blocked';
    });
    window.scrollTo=()=>{throw Error('page override')};
    </script>"#;
    call(
        host,
        json!({"op":"load_interactive","html":html,"view":view(300)}),
    )
    .unwrap()
}

fn version(r: &Reply) -> Value {
    json!({"document":r.metadata["document"],"revision":r.metadata["revision"]})
}

fn has_text(host: &mut Endpoint, r: &Reply, text: &str) -> bool {
    let reply = call(
        host,
        json!({"op":"search","version":version(r),"query":text}),
    )
    .unwrap();
    reply.metadata["matches"].as_u64().unwrap() > 0
}

#[test]
fn committed_value_is_literal_ordered_and_unprivileged() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let page = load(&mut host);
    let hit = |host: &mut Endpoint, y| {
        call(
            host,
            json!({"op":"hit","version":version(&page),"x":10,"y":y}),
        )
        .unwrap()
        .metadata
    };
    assert_eq!(hit(&mut host, 12)["field"], "text");
    assert!(hit(&mut host, 50).get("field").is_none());
    let value = "test'<>\"\\";
    let invalid = json!({"op":"set_value","version":version(&page),"x":10,"y":50,"value":value});
    assert!(matches!(
        call(&mut host, invalid),
        Err(Error::InvalidRequest)
    ));
    let input = json!({"op":"set_value","version":version(&page),"x":10,"y":12,"value":value});
    let edited = call(&mut host, input.clone()).unwrap();
    assert!(has_text(
        &mut host,
        &edited,
        &format!("input change {value}")
    ));
    assert_ne!(edited.png, page.png);
    assert!(edited.metadata.get("action").is_none());
    assert!(matches!(call(&mut host, input), Err(Error::Stale)));
}

#[test]
fn scroll_events_use_clamped_offsets_and_latest_view() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let page = load(&mut host);
    let scroll = |r: &Reply, y: f64| json!({"op":"scroll","version":version(r),"x":0,"y":y});
    let down = call(&mut host, scroll(&page, 42.)).unwrap();
    assert_eq!(down.metadata["scroll"], json!([0., 42.]));
    assert!(has_text(&mut host, &down, "scroll 1 300 42"));
    assert!(down.metadata.get("action").is_none());
    let same = call(&mut host, scroll(&down, 42.)).unwrap();
    assert_eq!(version(&same), version(&down));
    let wide = call(
        &mut host,
        json!({"op":"reflow","version":version(&down),"view":view(350)}),
    )
    .unwrap();
    let back = call(&mut host, scroll(&wide, -500.)).unwrap();
    assert_eq!(back.metadata["scroll"], json!([0., 0.]));
    assert!(has_text(&mut host, &back, "scroll 2 350 0"));
    assert!(matches!(
        call(&mut host, scroll(&down, 0.)),
        Err(Error::Stale)
    ));
}

#[test]
fn generated_boxes_keep_their_source_targets_and_clips() {
    let mut s = fl_host::Session::default();
    let html = include_str!("form_hit.html");
    let v = s
        .load_package(html, Arc::new(Assets), View::default())
        .unwrap();
    for (idx, y) in [(0, 20.), (1, 60.), (2, 100.)] {
        for x in [3., 12., 64., 130.] {
            let hit = s.hit(v, x, y).unwrap().unwrap();
            assert_eq!(hit.path, format!("1/{idx}"), "{x},{y}");
        }
    }
    assert_eq!(
        s.hit(v, 20., 135.).unwrap().unwrap().href,
        Some("entry://x")
    );
    assert_ne!(
        s.hit(v, 95., 135.).unwrap().and_then(|h| h.href),
        Some("entry://x")
    );
}

#[test]
fn textarea_and_select_commit_to_live_controls() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let html = r#"<!doctype html><style>
    @font-face{font-family:A;src:url(a.woff)}
    body{margin:0;font:14px A}select,textarea{display:block;width:180px;height:40px;margin:0}
    </style><textarea></textarea><select><option value="a">A</option><option value="b">B</option></select>
    <div id="out"></div><script>
    document.addEventListener('change',e=>document.getElementById('out').textContent='result '+e.target.value);
    </script>"#;
    let page = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":view(300)}),
    )
    .unwrap();
    let mut update = |r: &Reply, y: u32, value: &str| {
        let reply = call(
            &mut host,
            json!({"op":"set_value","version":version(r),"x":12,"y":y,"value":value}),
        )
        .unwrap();
        assert!(has_text(&mut host, &reply, &format!("result {value}")));
        reply
    };
    let first = update(&page, 20, "word");
    update(&first, 62, "b");
}

#[test]
fn vertical_scroll_clamps_left_and_reports_the_same_position() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let mut settings = view(300);
    settings["writing_mode"] = json!("vertical-rl");
    let html = r#"<!doctype html><style>
    @font-face{font-family:A;src:url(a.woff)}
    html{writing-mode:vertical-rl} body{margin:0;width:1200px;font:14px A}
    </style><body><div id="out"></div><script>
    window.addEventListener('scroll',()=>document.getElementById('out').textContent='left '+scrollX);
    </script>"#;
    let page = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":settings}),
    )
    .unwrap();
    let left = page.metadata["limits"][0][0].as_f64().unwrap();
    assert!(left < 0.);
    let reply = call(
        &mut host,
        json!({"op":"scroll","version":version(&page),"x":-10000,"y":0}),
    )
    .unwrap();
    assert_eq!(reply.metadata["scroll"], json!([left, 0.]));
    assert!(has_text(&mut host, &reply, &format!("left {left}")));
}

#[test]
fn card_commands_require_explicit_scope_and_real_click() {
    let html = r#"<!doctype html><style>body{margin:0;height:1200px}input,div{display:block;width:140px;height:32px}</style>
    <input id='edit'><div id='a'>a</div><script>
    pycmd('showAnswer');
    const a=document.getElementById('a');
    a.onclick=()=>{pycmd('showAnswer-extra');pycmd('showAnswer');location.href='sound://denied'};
    a.click();
    document.getElementById('edit').oninput=()=>pycmd('showAnswer');
    window.addEventListener('scroll',()=>pycmd('showAnswer'));
    </script>"#;
    let load = json!({"op":"load_interactive","html":html,"view":view(300)});
    let mut ordinary = Endpoint::interactive(Arc::new(Assets));
    assert!(matches!(
        call(&mut ordinary, load.clone()),
        Err(Error::Render(_))
    ));
    let mut host = Endpoint::interactive_card(Arc::new(Assets), ["showAnswer".to_owned()].into());
    let page = call(&mut host, load).unwrap();
    assert!(page.metadata.get("action").is_none());
    let edited = call(
        &mut host,
        json!({"op":"set_value","version":version(&page),"x":8,"y":12,"value":"word"}),
    )
    .unwrap();
    assert!(edited.metadata.get("action").is_none());
    let moved = call(
        &mut host,
        json!({"op":"scroll","version":version(&edited),"x":0,"y":10}),
    )
    .unwrap();
    assert!(moved.metadata.get("action").is_none());
    let click = call(
        &mut host,
        json!({"op":"activate","version":version(&moved),"x":8,"y":40}),
    )
    .unwrap();
    assert_eq!(
        click.metadata["action"],
        json!({"kind":"pycmd","target":"showAnswer"})
    );
}

#[test]
fn pointer_events_skip_overlays_but_allow_explicit_descendants() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let html = include_str!("pointer_layers.html");
    let page = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":view(300)}),
    )
    .unwrap();
    let paths = [(12, 10, "1/0"), (61, 35, "1/1/0/0"), (20, 88, "1/2/0")];
    for (x, y, path) in paths {
        let hit = call(
            &mut host,
            json!({"op":"hit","version":version(&page),"x":x,"y":y}),
        )
        .unwrap();
        assert_eq!(hit.metadata["path"], path);
    }
    let activated = call(
        &mut host,
        json!({"op":"activate","version":version(&page),"x":12,"y":10}),
    )
    .unwrap();
    assert_eq!(
        activated.metadata["action"],
        json!({"kind":"entry","target":"under"})
    );
}

#[test]
fn user_selection_respects_disabled_and_atomic_groups_without_losing_search() {
    let html = include_str!("selection_policy.html").replace(
        "../../../crates/fl_engine/tests/corpus/assets/ahem.woff",
        "a.woff",
    );
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let page = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":view(340)}),
    )
    .unwrap();
    let mut hit = |index: u32| {
        call(
            &mut host,
            json!({"op":"hit","version":version(&page),"x":index*16+8,"y":10}),
        )
        .unwrap()
        .metadata
    };
    for i in [2, 4, 14] {
        let blocked = hit(i);
        assert_eq!(blocked["matches"], 0, "{i}");
        assert_eq!(blocked["overlay"], json!([]));
    }
    for i in [0, 6, 8, 16] {
        let allowed = hit(i);
        assert_eq!(allowed["matches"], 1);
        assert_eq!(allowed["overlay"].as_array().unwrap().len(), 14);
    }
    for i in [10, 12] {
        let all = hit(i);
        assert_eq!(all["matches"], 1);
        assert_eq!(all["overlay"].as_array().unwrap().len(), 6);
    }
    assert!(has_text(&mut host, &page, "CdEf"));
    assert!(page.metadata["semantics"].to_string().contains("CdEf"));
}

/// 调整视口后先读取几何再改变 DOM，保证不会靠 DOM 变动碰巧刷新布局。
#[test]
fn scripts_measure_the_package_stylesheet_and_latest_view() {
    struct Sheet;
    impl ResourceProvider for Sheet {
        fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
            match (kind,key) {
                (ResourceKind::Stylesheet,"css/layout.css")=>Some(b"@font-face{font-family:A;src:url(../a.woff)}body{margin:0;font:12px A}#tap{width:50%;height:40px}#inner{width:50%;height:10px}".to_vec()),
                (ResourceKind::Font,"a.woff")=>Some(include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec()),
                _=>panic!("unregistered resource"),
            }
        }
    }
    let mut host = Endpoint::interactive(Arc::new(Sheet));
    let html = r#"<!doctype html><link rel=stylesheet href="css/layout.css"><body><div id=tap><div id=inner></div></div><p id=out></p><script>
    const tap=document.getElementById('tap'),inner=document.getElementById('inner'),out=document.getElementById('out');
    const wide=matchMedia('(min-width: 350px)');
    function measure(){
      const width=inner.getBoundingClientRect().width;
      out.textContent=[width,tap.offsetWidth,getComputedStyle(inner).width,wide.matches,window.innerWidth,devicePixelRatio].join('/');
    }
    measure();
    tap.onclick=measure;
    </script>"#;
    let page = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":view(300)}),
    )
    .unwrap();
    assert_eq!(
        page.metadata["semantics"][0]["label"],
        "75/150/75px/false/300/1"
    );
    let mut larger = view(400);
    larger["dpr"] = json!(2);
    let wide = call(
        &mut host,
        json!({"op":"reflow","version":version(&page),"view":larger}),
    )
    .unwrap();
    let clicked = call(
        &mut host,
        json!({"op":"activate","version":version(&wide),"x":20,"y":20}),
    )
    .unwrap();
    assert_eq!(
        clicked.metadata["semantics"][0]["label"],
        "100/200/100px/true/400/2"
    );
}

#[test]
fn script_measurement_after_dom_writes_keeps_the_same_package_boundary() {
    let mut host = Endpoint::interactive(Arc::new(Assets));
    let html = r#"<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}body{margin:0;font:12px A}#outer{width:50%}#child{width:50%}</style>
    <div id=outer><div id=child>word</div></div><p id=out></p>
    <script>const child=document.getElementById('child');
    const before=child.offsetWidth;
    document.getElementById('outer').style.width='80%';
    const after=child.offsetWidth;
    document.getElementById('out').textContent=before+' to '+after;
    </script>"#;
    let page = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":view(300)}),
    )
    .unwrap();
    assert!(has_text(&mut host, &page, "75 to 120"));
}

#[test]
fn synchronous_layout_and_paint_share_fonts_only_for_one_command() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct Counter(AtomicUsize);
    impl ResourceProvider for Counter {
        fn read(&self, kind: ResourceKind, key: &str, limit: u64) -> Option<Vec<u8>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Assets.read(kind, key, limit)
        }
    }
    let source = Arc::new(Counter::default());
    let mut host = Endpoint::interactive(source.clone());
    let html = r#"<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}body{margin:0;font:16px A}</style><div id=box style="height:50px">text</div><script>
    const box=document.getElementById('box');
    function measure(){box.style.width='50%'; const n=box.offsetWidth;box.style.width='75%';box.textContent=n+'/'+box.offsetWidth}
    measure();box.onclick=measure;
    </script>"#;
    let page = call(
        &mut host,
        json!({"op":"load_interactive","html":html,"view":view(300)}),
    )
    .unwrap();
    assert_eq!(page.metadata["semantics"][0]["label"], "150/225");
    assert_eq!(source.0.load(Ordering::Relaxed), 1);
    let next = call(
        &mut host,
        json!({"op":"activate","version":version(&page),"x":6,"y":6}),
    )
    .unwrap();
    assert_eq!(source.0.load(Ordering::Relaxed), 2);
    call(
        &mut host,
        json!({"op":"reflow","version":version(&next),"view":view(320)}),
    )
    .unwrap();
    assert_eq!(source.0.load(Ordering::Relaxed), 3);
}
