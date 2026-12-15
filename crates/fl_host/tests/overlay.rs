use fl_engine::frame::Command;
use fl_host::{
    overlay::{Highlight, Track},
    Error, Session, View,
};
use std::path::Path;

#[test]
fn highlight_uses_real_vertical_and_horizontal_ruby_geometry() {
    for mode in ["horizontal-tb", "vertical-rl"] {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/fonts");
        let html = format!(
            r#"<!doctype html><link rel="stylesheet" href="fonts.css"><style>body{{font-family:var(--fl-font-japanese);writing-mode:{mode}}}</style><p>一<ruby>漢<rt>かん</rt></ruby>二</p>"#
        );
        let mut s = Session::default();
        let v = s.load(&html, &root, View::default()).unwrap();
        let snapshot = s.snapshot(v).unwrap();
        let base = snapshot.frame.clone();
        let body = Highlight {
            track: Track::Body,
            ranges: vec![0..2, 1..3],
            color: [255, 170, 0, 80],
        };
        let ruby = Highlight {
            track: Track::Ruby,
            ranges: vec![0..1, 1..2],
            color: [0, 90, 240, 128],
        };
        let layers = [body, ruby];
        let frame = s.highlighted_frame(v, &layers).unwrap();
        assert_eq!(s.snapshot(v).unwrap().frame, base);
        assert_eq!(s.highlighted_frame(v, &[]).unwrap(), base);
        assert_eq!(frame.commands[..base.commands.len()], base.commands);
        let suffix = &frame.commands[base.commands.len()..];
        assert_eq!(suffix, s.overlay_commands(v, &layers).unwrap());
        let mut cmds = suffix.iter();
        for (layer, text) in layers
            .iter()
            .zip([&snapshot.text.body, &snapshot.text.ruby])
        {
            let [r, g, b, a] = layer.color;
            assert!(
                matches!(cmds.next(), Some(Command::Push{opacity,clip:Some(_),..}) if *opacity==f64::from(a)/255.)
            );
            for range in &layer.ranges {
                for expected in text.rects(range.clone()).unwrap() {
                    let Some(Command::Box { rect, color, .. }) = cmds.next() else {
                        panic!("缺少高亮")
                    };
                    assert_eq!(*color, [r, g, b, 255]);
                    assert_eq!(
                        [rect.x, rect.y, rect.width, rect.height],
                        [expected.x, expected.y, expected.width, expected.height]
                    );
                }
            }
            assert!(matches!(cmds.next(), Some(Command::Pop)));
        }
        assert_eq!(cmds.next(), None);
        let invalid = Highlight {
            track: Track::Body,
            ranges: vec![0..1, 2..5],
            color: [0; 4],
        };
        assert_eq!(s.overlay_commands(v, &[invalid]), Err(Error::InvalidRange));
        s.reflow(
            v,
            View {
                width: 240.,
                ..View::default()
            },
        )
        .unwrap();
        assert_eq!(s.overlay_commands(v, &layers), Err(Error::Stale));
    }
}
