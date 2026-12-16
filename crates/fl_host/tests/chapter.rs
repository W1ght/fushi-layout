use fl_host::{
    endpoint::{Endpoint, Reply, PROTOCOL},
    Error, ResourceKind, ResourceProvider,
};
use serde_json::{json, Value};
use std::sync::Arc;

struct Pack;
impl ResourceProvider for Pack {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        match (kind, key) {
            (ResourceKind::Font, "fonts/a.woff") => {
                Some(include_bytes!("../../fl_engine/tests/corpus/assets/ahem.woff").to_vec())
            }
            _ => None,
        }
    }
}

fn call(host: &mut Endpoint, r: Value) -> Result<Reply, Error> {
    host.dispatch(PROTOCOL, &serde_json::to_vec(&r).unwrap())
}
fn version(p: &Reply) -> Value {
    json!({"document":p.metadata["document"],"revision":p.metadata["revision"]})
}
fn settings(mode: &str, size: u32) -> Value {
    json!({"width":240,"height":150,"dpr":1,"font_size":size,"writing_mode":mode,"theme":"light"})
}
fn chapter(body: &str, count: usize) -> Value {
    let html = format!(
        r#"<!doctype html><html data-fl-flow="neutral"><style>@font-face{{font-family:A;src:url(../fonts/a.woff)}}body{{font-family:A;margin:0}}p{{margin:0;line-height:2}}</style><body>{body}"#
    );
    json!({"op":"load_chapter","entry":"book/ch.html","chapter":"v1/3","units":count,"html":html,"view":settings("horizontal-tb",16)})
}
fn locate(host: &mut Endpoint, page: &Reply, unit: usize) -> Value {
    call(
        host,
        json!({"op":"chapter_points","version":version(page),"offsets":[unit]}),
    )
    .unwrap()
    .metadata["points"][0]
        .clone()
}
fn restore(host: &mut Endpoint, p: &Reply, anchor: &Value) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"restore_anchor","version":version(p),"anchor":anchor}),
    )
}

#[test]
fn repeat_restore_after_reopen_and_axis_change() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let req = chapter(&"<p>word word</p>".repeat(64), 128);
    let page = call(&mut host, req.clone()).unwrap();
    let anchor = json!({"chapter":"v1/3","unit":95,"cp":119});
    let point = locate(&mut host, &page, 95);
    assert!(point["rect"]["y"].as_f64().unwrap() > 150.);
    assert_eq!(point["offset"], 5);
    let moved = restore(&mut host, &page, &anchor).unwrap();
    assert!(matches!(
        restore(&mut host, &page, &anchor),
        Err(Error::Stale)
    ));
    let again = restore(&mut host, &moved, &anchor).unwrap();
    assert_eq!(version(&again), version(&moved));
    assert_eq!(again.png, moved.png);
    let p = &moved.metadata["point"];
    assert_eq!(p["path"], point["path"]);
    let r = &p["rect"];
    let hit=call(&mut host,json!({"op":"hit","version":version(&again),"x":r["x"].as_f64().unwrap()+22.,"y":r["y"].as_f64().unwrap()+5.})).unwrap();
    assert_eq!(hit.metadata["anchor"], anchor);
    let wide = call(
        &mut host,
        json!({"op":"reflow","version":version(&again),"view":settings("vertical-rl",20)}),
    )
    .unwrap();
    let turned = restore(&mut host, &wide, &anchor).unwrap();
    assert!(turned.metadata["scroll"][0].as_f64().unwrap() < 0.);
    assert_eq!(turned.metadata["point"]["path"], point["path"]);
    let reopened = call(&mut host, req).unwrap();
    assert_ne!(version(&reopened), version(&page));
    assert_eq!(
        restore(&mut host, &reopened, &anchor).unwrap().png,
        moved.png
    );
}

#[test]
fn reject_mismatched_invisible_or_foreign_anchors_without_replacing_document() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter("<p>safe <span hidden>hidden</span> end</p>", 3),
    )
    .unwrap();
    assert_eq!(locate(&mut host, &page, 2)["cp"], 101);
    for (key, unit, cp) in [
        ("v1/3", 1, 104),
        ("v1/3", 3, 101),
        ("other", 0, 115),
        ("v1/3", 0, 100),
    ] {
        let anchor = json!({"chapter":key,"unit":unit,"cp":cp});
        assert!(matches!(
            restore(&mut host, &page, &anchor),
            Err(Error::InvalidRange)
        ));
    }
    let mut req = chapter("<p>wrong count</p>", 1);
    assert!(matches!(
        call(&mut host, req.clone()),
        Err(Error::InvalidRange)
    ));
    req["entry"] = json!("../forbidden");
    assert!(matches!(call(&mut host, req), Err(Error::InvalidRequest)));
    for offsets in [json!([]), json!([0, 99]), json!(vec![0; 65])] {
        assert!(matches!(
            call(
                &mut host,
                json!({"op":"chapter_points","version":version(&page),"offsets":offsets})
            ),
            Err(Error::InvalidRequest | Error::InvalidRange)
        ));
    }
    assert_eq!(
        call(&mut host, json!({"op":"frame","version":version(&page)}))
            .unwrap()
            .png,
        page.png
    );
}

#[test]
fn study_units_skip_annotations_and_chrome_use_utf16_and_preserve_words() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let body="<p>。Don't Cafe\u{301} 2026 <ruby>X<rp>(</rp><rt>read</rt><rp>)</rp></ruby><span data-fushi-chrome>UI</span> Z</p><script>throw Error()</script>";
    let page = call(&mut host, chapter(body, 5)).unwrap();
    assert_eq!(locate(&mut host, &page, 0)["offset"], 1);
    assert_eq!(locate(&mut host, &page, 1)["offset"], 7);
    assert_eq!(locate(&mut host, &page, 2)["offset"], 13);
    assert_eq!(locate(&mut host, &page, 3)["cp"], 88);
    assert_eq!(locate(&mut host, &page, 4)["cp"], 90);
    let page = call(&mut host, chapter("<p>𠀀水あア한〇กກកကཀ</p>", 11)).unwrap();
    assert_eq!(page.metadata["units"], 11);
}

#[test]
fn hidden_units_keep_their_index_and_author_display_can_reveal_them() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter(
            "<div hidden>skip</div><p hidden style='display:block'>shown</p>",
            2,
        ),
    )
    .unwrap();
    assert_eq!(page.metadata["semantics"].as_array().unwrap().len(), 1);
    assert_eq!(page.metadata["semantics"][0]["label"], "shown");
    assert_eq!(locate(&mut host, &page, 1)["unit"], 1);
}

fn progress(host: &mut Endpoint, page: &Reply, norm: u16) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"restore_progress","chapter":"v1/3","version":version(page),"norm":norm}),
    )
}

#[test]
fn progress_uses_parent_start_and_skips_hidden_text_only_for_estimates() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let body = "<p>one</p><p hidden>two three</p><p style='padding-top:16px'>four five</p><p hidden>six seven</p><aside style='height:500px'></aside>";
    let page = call(&mut host, chapter(body, 7)).unwrap();
    for n in [0, 9900, 10000] {
        assert!(matches!(
            progress(&mut host, &page, n),
            Err(Error::InvalidRange)
        ));
    }
    let p = progress(&mut host, &page, 1000).unwrap();
    assert_eq!(p.metadata["point"]["unit"], 3);
    assert_eq!(p.metadata["scroll"], json!([0., 32.]));
    assert!(matches!(
        progress(&mut host, &page, 5000),
        Err(Error::Stale)
    ));
    for norm in [5000, 7000, 8000] {
        let next = progress(&mut host, &p, norm).unwrap();
        assert_eq!(next.metadata["point"]["unit"], 3);
        assert_eq!(version(&p), version(&next));
    }
    let end = progress(&mut host, &p, 9899).unwrap();
    assert!(end.metadata["point"].is_null());
    assert_eq!(end.png, p.png);
    assert!(matches!(
        restore(&mut host, &p, &json!({"chapter":"v1/3","unit":1,"cp":116})),
        Err(Error::InvalidRange)
    ));
}

#[test]
fn exit_probe_uses_current_view_and_never_invents_a_position() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(
        &mut host,
        chapter(
            &format!(
                "<aside style='height:300px'></aside><p hidden>skip</p>{}",
                "<p>word</p>".repeat(20)
            ),
            21,
        ),
    )
    .unwrap();
    let probe = |h: &mut Endpoint, p: &Reply| {
        call(h, json!({"op":"first_visible_unit","version":version(p)}))
    };
    let empty = probe(&mut host, &page).unwrap();
    assert!(empty.metadata.get("point").unwrap().is_null());
    assert!(empty.png.is_empty());
    let moved = progress(&mut host, &page, 5000).unwrap();
    assert!(matches!(probe(&mut host, &page), Err(Error::Stale)));
    let current = probe(&mut host, &moved).unwrap();
    assert_eq!(version(&current), version(&moved));
    assert_eq!(current.metadata["point"], locate(&mut host, &moved, 11));
}

fn window(host: &mut Endpoint, page: &Reply) -> Result<Value, Error> {
    let reply = call(host, json!({"op":"reading_window","version":version(page)}))?;
    assert_eq!(version(&reply), version(page));
    assert!(reply.png.is_empty());
    Ok(reply.metadata)
}

fn scroll(host: &mut Endpoint, page: &Reply, y: f64) -> Reply {
    call(
        host,
        json!({"op":"scroll","version":version(page),"x":0.,"y":y}),
    )
    .unwrap()
}

#[test]
fn window_probe_separates_caret_line_and_glyph_and_terminal_progress() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host, chapter(&"<p>word</p>".repeat(20), 20)).unwrap();
    let first = window(&mut host, &page).unwrap();
    assert_eq!(first["read"], 0);
    assert_eq!(first["end"], 4);
    assert_eq!(first["point"]["unit"], 0);
    let moved = scroll(&mut host, &page, 22.);
    assert!(matches!(window(&mut host, &page), Err(Error::Stale)));
    let partial = window(&mut host, &moved).unwrap();
    assert_eq!(partial["point"]["unit"], 0);
    assert_eq!(partial["read"], 0);
    assert_eq!(partial["end"], 5);
    let end = scroll(&mut host, &moved, 5000.);
    let terminal = window(&mut host, &end).unwrap();
    assert_eq!(terminal["at_end"], true);
    assert_eq!(terminal["read"], 20);
    assert_eq!(terminal["end"], 20);
    assert_eq!(terminal["point"]["unit"], 15);
    let back = scroll(&mut host, &end, 0.);
    let reflow = call(
        &mut host,
        json!({"op":"reflow","version":version(&back),"view":settings("horizontal-tb",20)}),
    )
    .unwrap();
    assert_eq!(window(&mut host, &reflow).unwrap()["end"], 4);
    let resized = scroll(&mut host, &reflow, 40.);
    assert_eq!(window(&mut host, &resized).unwrap()["read"], 1);
}

#[test]
fn wrapped_word_is_read_at_its_last_letter_and_media_never_fabricates_text() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<p style='word-break:break-all;width:64px'>abcdefgh</p><p>stop</p><div style='height:600px'></div>",2)).unwrap();
    let middle = scroll(&mut host, &page, 32.);
    assert_eq!(window(&mut host, &middle).unwrap()["read"], 0);
    let next = scroll(&mut host, &middle, 64.);
    assert_eq!(window(&mut host, &next).unwrap()["read"], 1);
    let mut blank = call(&mut host, chapter("<div style='height:600px'></div>", 0)).unwrap();
    for (y, done) in [(0., false), (150., false), (450., true)] {
        blank = scroll(&mut host, &blank, y);
        let probe = window(&mut host, &blank).unwrap();
        assert_eq!(probe["at_end"], done);
        assert_eq!(probe["total"], 0);
        assert!(probe["point"].is_null());
    }
}

fn native(host: &mut Endpoint, page: &Reply, target: Value) -> Result<Reply, Error> {
    call(
        host,
        json!({"op":"native_page","version":version(page),"target":target}),
    )
}
fn by_page(n: usize) -> Value {
    json!({"kind":"page","index":n})
}
fn by_unit(n: usize, cp: u32) -> Value {
    json!({"kind":"anchor","anchor":{"chapter":"v1/3","unit":n,"cp":cp}})
}

#[test]
fn native_forced_break_blank_page_and_byte_exact_repeated_paint() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<style>body{background:#efefef}p{background:green}</style><p>one</p><div style='break-before:right;height:2px'></div><p style='break-before:page'>one</p>",2)).unwrap();
    let first = native(&mut host, &page, by_page(0)).unwrap();
    // 仓库按 Blink 的断页规则，right 只换页。中间页由空块显式占用。
    assert_eq!(first.metadata["pages"], 3);
    assert_eq!(first.metadata["count"], 1);
    assert_eq!(first.metadata["side"], "right");
    let blank = native(&mut host, &page, by_page(1)).unwrap();
    assert_eq!(blank.metadata["side"], "left");
    assert!(blank.metadata["first"].is_null() && blank.metadata["last"].is_null());
    assert_eq!(blank.metadata["count"], 0);
    assert_ne!(first.png, blank.png);
    let last = native(&mut host, &page, by_unit(1, 111)).unwrap();
    assert_eq!(last.metadata["page"], 2);
    assert_eq!(last.metadata["first"], last.metadata["selected"]);
    assert_eq!(last.png, first.png);
    assert_eq!(native(&mut host, &page, by_page(0)).unwrap().png, first.png);
    assert!(matches!(
        native(&mut host, &page, by_unit(1, 112)),
        Err(Error::InvalidRange)
    ));
    assert!(matches!(
        native(&mut host, &page, by_page(3)),
        Err(Error::InvalidRange)
    ));
    assert_eq!(window(&mut host, &page).unwrap()["point"]["unit"], 0);
}

#[test]
fn native_reflow_preserves_exact_unit_across_axes_and_rejects_stale_pages() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page = call(&mut host, chapter(&"<p>one two</p>".repeat(40), 80)).unwrap();
    let anchor = by_unit(55, 116);
    let before = native(&mut host, &page, anchor.clone()).unwrap();
    let wide = call(
        &mut host,
        json!({"op":"reflow","version":version(&page),"view":settings("vertical-rl",20)}),
    )
    .unwrap();
    assert!(matches!(
        native(&mut host, &page, by_page(0)),
        Err(Error::Stale)
    ));
    let after = native(&mut host, &wide, anchor).unwrap();
    assert_eq!(after.metadata["reverse"], true);
    assert_ne!(after.metadata["page"], before.metadata["page"]);
    for k in ["path", "node_index", "unit", "offset", "cp"] {
        assert_eq!(
            after.metadata["selected"][k],
            before.metadata["selected"][k]
        );
    }
    let mut unit = 0;
    let pages = after.metadata["pages"].as_u64().unwrap() as usize;
    for n in 0..pages {
        let p = native(&mut host, &wide, by_page(n)).unwrap();
        assert_eq!(p.metadata["ordered"], true);
        assert_eq!(p.metadata["unplaced"], 0);
        assert_eq!(p.metadata["first"]["unit"], unit);
        unit += p.metadata["count"].as_u64().unwrap();
        assert_eq!(p.metadata["last"]["unit"], unit - 1);
        let r = &p.metadata["first"]["rect"];
        assert!((0. ..240.).contains(&r["x"].as_f64().unwrap()));
    }
    assert_eq!(unit, 80);
    for (offset, norm, landing, n) in [
        (0, 10000, "start", 0),
        (-1, 9900, "end", pages - 1),
        (80, 2000, "invalid_start", 0),
        (
            55,
            0,
            "exact",
            after.metadata["page"].as_u64().unwrap() as usize,
        ),
    ] {
        let p = native(
            &mut host,
            &wide,
            json!({"kind":"bookmark","chapter":"v1/3","char_offset":offset,"norm":norm}),
        )
        .unwrap();
        assert_eq!(p.metadata["page"], n);
        assert_eq!(p.metadata["landing"], landing);
    }
    let approx = native(
        &mut host,
        &wide,
        json!({"kind":"bookmark","chapter":"v1/3","char_offset":-1,"norm":5000}),
    )
    .unwrap();
    assert_eq!(approx.metadata["landing"], "approximate");
    assert_eq!(approx.metadata["selected"]["unit"], 40);
}

#[test]
fn native_vertical_page_paint_keeps_shifted_text_visible() {
    let mut host = Endpoint::package(Arc::new(Pack));
    for css in [
        "",
        "html{overflow-y:hidden}",
        "body{overflow-y:clip}",
        "body{clip-path:inset(0)}",
        "body{isolation:isolate;position:relative}",
        "html{overflow-y:hidden}body{overflow-y:clip;clip-path:inset(0);isolation:isolate;position:relative}",
    ]{
        let mut req=chapter(&format!("<style>html,body{{writing-mode:vertical-rl;background:white}}{css}</style><p>one</p><p style='break-before:page'>one</p>"),2);
        req["view"]=settings("vertical-rl",16);
        let page=call(&mut host,req).unwrap();
        let a=native(&mut host,&page,by_page(0)).unwrap();
        let b=native(&mut host,&page,by_page(1)).unwrap();
        assert_eq!(a.metadata["first"]["rect"],b.metadata["first"]["rect"]);
        assert!(a.png==b.png,"竖排后续页与首页不一致 {css} {} {}",a.png.len(),b.png.len());
    }
}

#[test]
fn native_insets_do_not_map_hidden_units_to_another_page() {
    let mut host = Endpoint::package(Arc::new(Pack));
    let page=call(&mut host,chapter("<style>@page{size:200px 100px;margin:10px 20px}</style><p>first</p><p hidden>secret</p><p style='break-before:page'>last</p>",3)).unwrap();
    let last = native(&mut host, &page, by_unit(2, 108)).unwrap();
    assert_eq!(last.metadata["viewport"], json!([200., 100.]));
    assert_eq!(
        last.metadata["area"],
        json!({"x":20.,"y":10.,"width":160.,"height":80.})
    );
    assert_eq!(last.metadata["unplaced"], 1);
    assert_eq!(last.metadata["selected"]["rect"]["x"], 20.);
    for bad in [
        by_unit(1, 115),
        json!({"kind":"bookmark","chapter":"other","char_offset":0,"norm":0}),
        json!({"kind":"bookmark","chapter":"v1/3","char_offset":1,"norm":5000}),
    ] {
        assert!(matches!(
            native(&mut host, &page, bad),
            Err(Error::InvalidRange)
        ));
    }
    let estimate = native(
        &mut host,
        &page,
        json!({"kind":"bookmark","chapter":"v1/3","char_offset":-1,"norm":2500}),
    )
    .unwrap();
    assert_eq!(estimate.metadata["selected"], last.metadata["selected"]);
    assert_eq!(estimate.png, last.png);
}
