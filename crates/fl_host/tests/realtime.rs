use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::sync::Arc;
struct Empty;
impl ResourceProvider for Empty {
    fn read(&self, _: ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
        None
    }
}
fn call(host: &mut Endpoint, request: Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&request).unwrap())
}
fn version(page: &Reply) -> Value {
    json!({"document":page.metadata["document"],"revision":page.metadata["revision"]})
}
fn load(host: &mut Endpoint, html: &str, op: &str) -> Reply {
    let view = json!({"width":200,"height":120,"font_size":16,"writing_mode":"horizontal-tb","dpr":1,"theme":"light"});
    call(host, json!({"op":op,"html":html,"view":view})).unwrap()
}
fn tick(host: &mut Endpoint, page: &Reply, elapsed: u64) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"tick","version":version(page),"elapsed_ms":elapsed}),
    )
}
fn reference(width: u32) -> Vec<u8> {
    let html=format!("<!doctype html><style>body{{margin:0}}div{{height:40px;background:green;width:{width}px}}</style><div></div>");
    load(&mut Endpoint::package(Arc::new(Empty)), &html, "load").png
}

#[test]
fn timer_then_transition_matches_static_pixels_and_rejects_stale_ticks() {
    let mut host = Endpoint::interactive(Arc::new(Empty));
    let html = r#"<!doctype html><style>body{margin:0}div{height:40px;background:green;width:40px;transition:width 200ms linear}div.go{width:160px}</style>
    <div id="box"></div><script>setTimeout(()=>document.getElementById('box').className='go',100)</script>"#;
    let mut page = load(&mut host, html, "load_realtime");
    assert_eq!(page.metadata["timeline"]["next_ms"], 100);
    for (ms, width) in [
        (0, 40),
        (99, 40),
        (100, 40),
        (150, 70),
        (200, 100),
        (250, 130),
        (300, 160),
        (301, 160),
    ] {
        let next = tick(&mut host, &page, ms).unwrap();
        assert_eq!(next.metadata["timeline"]["elapsed_ms"], ms);
        assert!(
            next.png == reference(width),
            "采样时间 {ms}，目标宽度 {width}"
        );
        if ms > 0 {
            assert!(matches!(tick(&mut host, &page, ms), Err(Error::Stale)));
            assert!(matches!(
                tick(&mut host, &next, ms - 1),
                Err(Error::InvalidRequest)
            ));
        }
        page = next;
    }
    assert!(page.metadata["timeline"]["next_ms"].is_null());
    let ordinary = load(&mut host, html, "load_interactive");
    assert!(ordinary.png == reference(160));
    assert!(ordinary.metadata.get("timeline").is_none());
    assert!(matches!(
        tick(&mut host, &ordinary, 100),
        Err(Error::InvalidRequest)
    ));
}

#[test]
fn css_and_script_keyframes_interpolate_while_host_is_running() {
    for animation in [
        "<style>@keyframes grow{from{width:40px}to{width:160px}}div{animation:grow 200ms linear forwards}</style>",
        "<script>document.querySelector('div').animate([{width:'40px'},{width:'160px'}],{duration:200,fill:'forwards'})</script>",
    ]{
        let mut host=Endpoint::interactive(Arc::new(Empty));
        let html=format!("<!doctype html><style>body{{margin:0}}div{{height:40px;background:green;width:40px}}</style><div></div>{animation}");
        let page=load(&mut host,&html,"load_realtime");
        assert!(page.png==reference(40));
        let middle=tick(&mut host,&page,100).unwrap();
        assert!(middle.png==reference(100),"{animation}");
        let end=tick(&mut host,&middle,200).unwrap();
        assert!(end.png==reference(160));
    }
}

#[test]
fn suspended_clock_cannot_leak_click_privileges_into_timers() {
    let mut host = Endpoint::interactive(Arc::new(Empty));
    let html = r#"<!doctype html><style>body{margin:0}div{height:40px;background:green;width:40px}</style>
    <div id="box"></div><script>const box=document.getElementById('box');box.onclick=()=>setTimeout(()=>{location.href='entry://blocked';box.style.width='100px'},50);</script>"#;
    let first = load(&mut host, html, "load_realtime");
    let pressed = call(
        &mut host,
        json!({"op":"activate","version":version(&first),"x":5,"y":5}),
    )
    .unwrap();
    assert_eq!(pressed.metadata["timeline"]["next_ms"], 50);
    let later = tick(&mut host, &pressed, 50).unwrap();
    assert!(later.metadata.get("action").is_none());
    assert!(later.png == reference(100));
}

#[test]
fn replacing_the_same_image_slot_does_not_reuse_old_pixels() {
    let mut host = Endpoint::interactive(Arc::new(Empty));
    let mut oracle = Endpoint::package(Arc::new(Empty));
    let picture = r#"<!doctype html><style>body{margin:0;background:#5ab}img{width:96px;height:42px;opacity:.7}</style><img id="art" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='32' height='32'%3E%3Ccircle cx='14' cy='16' r='11' fill='red'/%3E%3C/svg%3E">"#;
    let red = load(&mut oracle, picture, "load").png;
    let blue = load(&mut oracle, &picture.replace("red", "blue"), "load").png;
    assert!(red != blue);
    let live=format!("{picture}<script>const art=document.getElementById('art'), first=art.src;setTimeout(()=>art.src=first.replace('red','blue'),50);setTimeout(()=>art.src=first,100);</script>");
    let mut page = load(&mut host, &live, "load_realtime");
    assert!(page.png == red);
    for (ms, expected) in [(30, &red), (50, &blue), (80, &blue), (100, &red)] {
        page = tick(&mut host, &page, ms).unwrap();
        assert!(&page.png == expected, "资源更新时刻 {ms}");
    }
}
