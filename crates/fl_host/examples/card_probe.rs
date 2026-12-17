//! 本机卡面测量。每面使用独立的脚本会话与资源包，输出仅含固定枚举和计数。
use fl_host::{ResourceKind, ResourceProvider, Session, View};
use fl_script::{ScriptConfig, ScriptSession};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};
use std::sync::Arc;

const LIMIT: u64 = 8 * 1024 * 1024;

struct Fonts(Vec<fl_engine::fonts::LoadedFont>);
impl ResourceProvider for Fonts {
    fn fallback_fonts(&self) -> &[fl_engine::fonts::LoadedFont] {
        &self.0
    }
    fn read(&self, _: ResourceKind, _: &str, _: u64) -> Option<Vec<u8>> {
        None
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Face {
    html: String,
    paint: bool,
}

fn measure(face: Face, fonts: &Arc<Fonts>) -> Result<Value, &'static str> {
    let config = ScriptConfig {
        media_requests: true,
        script_sources: Some(Default::default()),
        ..Default::default()
    };
    let mut js = ScriptSession::new(&face.html, config).map_err(|_| "init")?;
    let report = js.run_document_scripts().map_err(|_| "execution")?;
    let mut result = json!({"errors":report.errors.len(),"calls":report.dom_gaps,"mediaDenied":report.media_denied});
    for (key, name) in [
        ("reference", "ReferenceError:"),
        ("syntax", "SyntaxError:"),
        ("type", "TypeError:"),
    ] {
        result[key] = json!(report
            .errors
            .iter()
            .any(|msg| msg.lines().next().is_some_and(|head| head.contains(name))));
    }
    // 不回传异常消息、堆栈或页面提供的键名。
    for (key, token) in [
        ("notCallable", "not a function"),
        ("nullReceiver", "of null"),
        ("undefinedReceiver", "of undefined"),
        ("notConstructor", "not a constructor"),
        ("readOnly", "read-only"),
        ("invalidReceiver", "invalid receiver"),
        ("listener", "event listener"),
    ] {
        if report.errors.iter().any(|msg| {
            msg.lines()
                .next()
                .is_some_and(|s| s.contains("TypeError:") && s.contains(token))
        }) {
            result[key] = json!(true);
        }
    }
    if face.paint {
        let html = js.serialize_html().map_err(|_| "serialize")?;
        drop(js);
        let mut session = Session::default();
        let painted = session
            .load_package(&html, fonts.clone(), View::default())
            .and_then(|v| {
                let snapshot = session.snapshot(v)?;
                let image = fl_engine::rasterize(&snapshot.frame, &snapshot.fonts)
                    .map_err(fl_host::Error::Render)?;
                let first = image.data().get(..4);
                let non_uniform = image
                    .data()
                    .chunks_exact(4)
                    .any(|pixel| Some(pixel) != first);
                let text = !snapshot.text.body.value.trim().is_empty();
                Ok(json!({"nonUniform":non_uniform,"text":text}))
            });
        result["paint"] = painted.unwrap_or(Value::Null);
    }
    Ok(result)
}

fn main() -> io::Result<()> {
    let mut registry = fl_engine::fonts::FontRegistry::new();
    let mut loaded = Vec::new();
    for name in ["NotoSansJP", "NotoSansSC", "NotoSerif"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../conformance/fonts/files")
            .join(format!("{name}.ttf"));
        registry.load_file(name, &path).map_err(io::Error::other)?;
        loaded.push(
            registry
                .get(name)
                .ok_or(io::ErrorKind::InvalidData)?
                .clone(),
        );
    }
    let fonts = Arc::new(Fonts(loaded));
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut line = Vec::new();
        let n = input
            .by_ref()
            .take(LIMIT + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        if n as u64 > LIMIT || !line.ends_with(b"\n") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let result = serde_json::from_slice(&line)
            .map_err(|_| "input")
            .and_then(|face| measure(face, &fonts))
            .unwrap_or_else(|why| json!({"failure":why}));
        serde_json::to_writer(&mut output, &result)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "需要先运行 node conformance/fonts/fetch_fonts.mjs"]
    fn fallback_reaches_cjk_and_arabic_without_missing_glyphs() {
        let mut registry = fl_engine::fonts::FontRegistry::new();
        let mut fonts = Vec::new();
        for name in ["NotoSerif", "NotoSansJP", "NotoSansSC", "NotoNaskhArabic"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../conformance/fonts/files")
                .join(format!("{name}.ttf"));
            registry.load_file(name, &path).unwrap();
            fonts.push(registry.get(name).unwrap().clone());
        }
        let provider = Arc::new(Fonts(fonts));
        let mut session = Session::default();
        for text in ["春の朝", "南方的春天", "العربية", "abc 東京 العربية"]
        {
            let v = session
                .load_package(
                    &format!("<!doctype html><body style='font-family:absent,sans-serif'>{text}"),
                    provider.clone(),
                    View::default(),
                )
                .unwrap();
            let page = session.snapshot(v).unwrap();
            assert_eq!(page.text.body.value.trim(), text);
            let mut count = 0;
            for command in &page.frame.commands {
                if let fl_engine::frame::Command::GlyphRun { glyphs, .. } = command {
                    count += glyphs.len();
                    assert!(glyphs.iter().all(|g| g.glyph_id != 0));
                }
            }
            assert!(count > 0);
            assert!(page.png().is_ok());
        }
    }

    #[test]
    fn cards_are_isolated_and_output_has_no_private_text() {
        let fonts = Arc::new(Fonts(Vec::new()));
        let first=measure(Face{html:"<body>private<script>localStorage.setItem('secret','data'); new Audio('private').play().catch(()=>{});new WebSocket('private')</script>".into(), paint:false},&fonts).unwrap();
        assert_eq!(first["calls"]["WebSocket"], 1);
        assert_eq!(first["mediaDenied"], 1);
        assert!(first.get("paint").is_none());
        assert!(!first.to_string().contains("private"));
        let second=measure(Face{html:"<body><div style='width:30px;height:50px;background:red'></div><script>if(localStorage.getItem('secret'))throw Error()</script>".into(),paint:true},&fonts).unwrap();
        assert_eq!(second["errors"], 0);
        assert_eq!(second["paint"]["nonUniform"], true);
        assert!(fonts.read(ResourceKind::Script, "probe.ttf", 100).is_none());
        assert!(fonts.read(ResourceKind::Font, "private.ttf", 100).is_none());
    }
}
