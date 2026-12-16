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

#[test]
fn sentence_crosses_inline_boundaries_but_not_paragraphs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut session = Session::default();
    let v=session.load(r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese)}</style><p>一<span>二</span>。三</p><p>四<ruby>五<rt>ご</rt></ruby>。</p>"#,&root,View::default()).unwrap();
    let text = &session.snapshot(v).unwrap().text.body;
    assert_eq!(text.value, "一二。三四五。");
    assert_eq!(text.sentence(1), Some(0..3));
    assert_eq!(text.sentence(3), Some(3..4));
    assert_eq!(text.paragraph(3), Some(0..4));
    assert_eq!(text.paragraph(4), Some(4..7));
    assert_eq!(text.sentence(5), Some(4..7));
    assert_eq!(text.sentence(7), None);
}

#[test]
fn visibility_inherits_but_descendants_can_restore_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut s = Session::default();
    let html = r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese)}</style><p>一<span style="visibility:hidden">隠<span style="visibility:visible">二</span></span>三</p>"#;
    let v = s.load(html, &root, View::default()).unwrap();
    assert_eq!(s.snapshot(v).unwrap().text.body.value, "一二三");
}

#[test]
fn split_shaping_clusters_keep_their_text_and_hit_owner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    for (family, start, rest) in [
        ("latin", "f", "i"),
        ("myanmar", "စ", "ာ"),
        ("emoji", "👩", "\u{200d}💻"),
    ] {
        let mut session = Session::default();
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{{margin:0;font:40px var(--fl-font-{family})}}</style><a href="entry://word">{start}<span style="color:red">{rest}</span></a>"#
        );
        let version = session.load(&html, &root, View::default()).unwrap();
        let text = &session.snapshot(version).unwrap().text.body;
        let value = format!("{start}{rest}");
        assert_eq!(text.value, value);
        let end = value.encode_utf16().count();
        assert_eq!(text.find_ranges(&value), vec![0..end]);
        let rects = text.rects(0..end).unwrap();
        let first = &rects[0];
        assert!(first.width > 0. && rects.len() > 1, "{family}");
        assert!(
            rects[1..].iter().all(|r| r.width == 0.),
            "{family}: {rects:?}"
        );
        let hit = session
            .hit(
                version,
                first.x + 0.8 * first.width,
                first.y + 0.5 * first.height,
            )
            .unwrap()
            .unwrap();
        assert_eq!(hit.position, text.position(0), "{family}");
        assert_eq!(hit.href, Some("entry://word"));
    }
}
