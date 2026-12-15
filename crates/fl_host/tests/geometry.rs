use fl_host::{Error, Session, View};
use std::path::Path;

#[test]
fn hit_respects_topmost_transform_and_viewport() {
    let mut s = Session::default();
    let version=s.load(r#"<!doctype html><style>body{margin:0}a{position:absolute;left:0;top:0;width:40px;height:40px;background:red}#top{transform:translateX(20px)}</style><a href="back"></a><a id="top" href="front"></a>"#,Path::new("."),View::default()).unwrap();
    assert_eq!(
        s.hit(version, 10., 10.).unwrap().unwrap().href,
        Some("back")
    );
    assert_eq!(
        s.hit(version, 25., 10.).unwrap().unwrap().href,
        Some("front")
    );
    assert_eq!(s.hit(version, 361., 0.), Ok(None));
    assert_eq!(s.hit(version, f64::NAN, 0.), Err(Error::InvalidPoint));
}

#[test]
fn vertical_ruby_and_range_round_trip() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    assert!(
        root.join("files/NotoSansJP.ttf").is_file(),
        "请先运行 node conformance/fonts/fetch_fonts.mjs"
    );
    let mut s = Session::default();
    let version=s.load(r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese);writing-mode:vertical-rl}</style><p>一<a href="entry://word"><ruby>漢<rt>かん</rt></ruby></a><span style="display:none">非</span>二<br>三</p>"#,&root,View::default()).unwrap();
    let model = &s.snapshot(version).unwrap().text;
    assert_eq!(model.body.value, "一漢二\n三");
    assert_eq!(model.ruby.value, "かん");
    for span in &model.body.spans {
        assert_eq!(
            model
                .body
                .offset(model.body.position(span.range.start).unwrap()),
            Some(span.range.start)
        );
    }
    let rects = model.body.rects(1..2).unwrap();
    let r = &rects[0];
    let hit = s
        .hit(version, r.x + r.width / 2., r.y + r.height / 2.)
        .unwrap()
        .unwrap();
    assert_eq!(hit.href, Some("entry://word"));
    assert_eq!(hit.position, model.body.position(1));
    assert!(model.body.rects(0..99).is_none());
}
