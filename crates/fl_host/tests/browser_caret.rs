use fl_engine::glyph_metrics::{with_backend, GlyphMetricsBackend};
use fl_host::{Session, View};
use std::{fs, path::Path, process::Command};

#[test]
#[ignore = "需提供 FL_CHROME 和锁定字体，见 docs/host-api.md"]
fn browser_caret_and_ranges() {
    let chrome = std::env::var_os("FL_CHROME").expect("请设置 FL_CHROME");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let html = include_str!("caret.html");
    let dir = root
        .join("conformance/out/caret")
        .join(std::process::id().to_string());
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("probe.html");
    fs::write(&path, html).unwrap();
    let browser = Command::new(chrome)
        .args([
            "--headless",
            "--dump-dom",
            "--virtual-time-budget=5000",
            "--window-size=360,640",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        browser.status.success(),
        "{}",
        String::from_utf8_lossy(&browser.stderr)
    );
    let output = String::from_utf8(browser.stdout).unwrap();
    let rows: Vec<serde_json::Value> = serde_json::from_str(
        output
            .split_once("<body>")
            .unwrap()
            .1
            .split_once("</body>")
            .unwrap()
            .0,
    )
    .unwrap();
    assert_eq!(rows.len(), 27);
    let mut session = Session::default();
    let engine_html = html
        .split_once("<script>")
        .unwrap()
        .0
        .replace("../../../fonts/fonts.css", "fonts.css");
    let backend = if cfg!(target_os = "windows") {
        GlyphMetricsBackend::DirectWrite
    } else {
        GlyphMetricsBackend::FreeType
    };
    let v = with_backend(backend, || {
        session.load(
            &engine_html,
            &root.join("conformance/fonts"),
            View::default(),
        )
    })
    .unwrap();
    let model = &session.snapshot(v).unwrap().text;
    let mut failures = vec![];
    for row in &rows {
        let path = row["path"].as_str().unwrap();
        let i = row["i"].as_u64().unwrap() as u32;
        let span = model
            .body
            .spans
            .iter()
            .chain(&model.ruby.spans)
            .find(|s| s.source.path == path && s.source.node_index == 0 && s.source.offset == i)
            .expect("缺少源字素");
        let [r] = span.rects.as_slice() else {
            panic!("用例应为单矩形字素")
        };
        for (test, value) in [r.x, r.y, r.width, r.height]
            .iter()
            .zip(row["rect"].as_array().unwrap())
        {
            if (test - value.as_f64().unwrap()).abs() > 1. / 64. {
                failures.push(format!("{path} {i} 几何 {test} != {value}"));
            }
        }
        for point in row["points"].as_array().unwrap() {
            let hit = session
                .hit(v, point[0].as_f64().unwrap(), point[1].as_f64().unwrap())
                .unwrap()
                .and_then(|h| h.caret);
            let expected = point[2].as_i64().unwrap();
            if !hit.as_ref().is_some_and(|h| {
                h.path == path && h.node_index == 0 && i64::from(h.offset) == expected
            }) {
                failures.push(format!("{path} {i} {point} 实际 {hit:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "需提供 FL_CHROME"]
fn browser_float_hit_order() {
    compare_hits("float", include_str!("float_hit.html"), 200, 120);
}

#[test]
#[ignore = "需提供 FL_CHROME"]
fn browser_control_and_pseudo_hit_targets() {
    compare_hits("controls", include_str!("form_hit.html"), 140, 150);
}

#[test]
#[ignore = "需提供 FL_CHROME"]
fn browser_pointer_layers() {
    compare_hits("pointer", include_str!("pointer_layers.html"), 200, 120);
}

fn compare_hits(name: &str, html: &str, width: usize, height: usize) {
    let chrome = std::env::var_os("FL_CHROME").expect("请设置 FL_CHROME");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("conformance/out/hit-order")
        .join(std::process::id().to_string());
    fs::create_dir_all(&root).unwrap();
    let sample = root.join(format!("{name}.html"));
    let probe = r#"<script>
      const rows=[];
      for(let y=3;y<height;y+=10)for(let x=3;x<width;x+=10){
        const path=[];
        let el=document.elementFromPoint(x,y);
        while(el && el.parentElement){
          path.unshift(Array.from(el.parentElement.children).indexOf(el));
          el=el.parentElement;
        }
        rows.push([x,y,path.join('/')]);
      }
      document.body.textContent=JSON.stringify(rows);
    </script>"#;
    let probe = probe
        .replace("height", &height.to_string())
        .replace("width", &width.to_string());
    fs::write(&sample, format!("{html}{probe}")).unwrap();
    let result = Command::new(chrome)
        .args(["--headless", "--dump-dom", "--window-size=360,640"])
        .arg(&sample)
        .output()
        .unwrap();
    assert!(result.status.success());
    let output = String::from_utf8(result.stdout).unwrap();
    let rows: Vec<(u32, u32, String)> = serde_json::from_str(
        output
            .split_once("<body>")
            .unwrap()
            .1
            .split_once("</body>")
            .unwrap()
            .0,
    )
    .unwrap();
    assert_eq!(rows.len(), width / 10 * (height / 10));
    let mut host = Session::default();
    let v = host.load(html, &root, View::default()).unwrap();
    for (x, y, path) in rows {
        let hit = host.hit(v, f64::from(x), f64::from(y)).unwrap().unwrap();
        assert_eq!(hit.path, path, "({x},{y})");
    }
}

#[test]
#[ignore = "需提供 FL_CHROME"]
fn browser_selected_text_skips_non_selectable_descendants() {
    use fl_host::endpoint::{Endpoint, PROTOCOL};
    use serde_json::json;
    let chrome = std::env::var_os("FL_CHROME").expect("请设置 FL_CHROME");
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let dir = root
        .join("conformance/out/selection")
        .join(std::process::id().to_string());
    fs::create_dir_all(&dir).unwrap();
    let page = dir.join("selection.html");
    let html = include_str!("selection_policy.html").replace(
        "../../../crates/fl_engine/tests/corpus/assets/ahem.woff",
        "ahem.woff",
    );
    let assets = root.join("crates/fl_engine/tests/corpus/assets");
    fs::copy(assets.join("ahem.woff"), dir.join("ahem.woff")).unwrap();
    let script = r#"<script>
    const row=document.getElementById('row');
    const range=document.createRange();range.selectNodeContents(row);
    const selected=window.getSelection();selected.addRange(range);
    document.body.textContent=JSON.stringify([row.textContent,selected.toString()]);
    </script>"#;
    fs::write(&page, html.replace("</body>", &format!("{script}</body>"))).unwrap();
    let out = Command::new(chrome)
        .args(["--headless", "--dump-dom", "--window-size=340,200"])
        .arg(page)
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let (full, expected): (String, String) = serde_json::from_str(
        text.split_once("<body>")
            .unwrap()
            .1
            .split_once("</body>")
            .unwrap()
            .0,
    )
    .unwrap();
    let mut host = Endpoint::new(&assets).unwrap();
    let mut call = |msg| {
        host.dispatch(PROTOCOL, &serde_json::to_vec(&msg).unwrap())
            .unwrap()
            .metadata
    };
    let frame = call(
        json!({"op":"load","html":html,"view":{"width":340,"height":200,"dpr":1,"font_size":16,"writing_mode":"horizontal-tb","theme":"light"}}),
    );
    let hit = call(
        json!({"op":"hit","version":{"document":frame["document"],"revision":0},"x":8,"y":10}),
    );
    let selected: String = hit["overlay"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|cmd| cmd["rect"]["x"].as_f64())
        .map(|x| full.chars().nth((x / 16.).round() as usize).unwrap())
        .collect();
    assert_eq!(expected, "AbGhIjKlMnQr");
    assert_eq!(selected, expected);
}
