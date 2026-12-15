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
