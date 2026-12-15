use fl_host::{semantics::Role, Session, View};
use std::path::Path;

#[test]
fn semantics_respect_dom_order_and_separate_actions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
    let mut session = Session::default();
    let html = r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-japanese)}img{width:20px;height:20px}</style>
    <h2>第<span>一</span>章</h2><p>朝<ruby>日<rt>ひ</rt></ruby><a href="entry://x">辞<span>書</span></a>夜<span aria-hidden="true">隠</span></p><img alt="山" src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw=="><div aria-hidden="true"><p>隠</p></div>"#;
    let v = session.load(html, &root, View::default()).unwrap();
    let entries = &session.snapshot(v).unwrap().text.semantics;
    let actual: Vec<_> = entries.iter().map(|e| (e.role, e.label.trim())).collect();
    assert_eq!(
        actual,
        vec![
            (Role::Heading(2), "第一章"),
            (Role::Text, "朝日"),
            (Role::Link, "辞書"),
            (Role::Text, "夜"),
            (Role::Image, "山")
        ]
    );
    assert!(entries
        .iter()
        .all(|e| e.bounds.width > 0. && e.bounds.height > 0.));
}
