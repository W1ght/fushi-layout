//! 从固定的原创冒烟页生成 Flutter 示例用的帧元数据与高亮。
use fl_host::{
    overlay::{Highlight, Track},
    Session, View,
};
use std::{fs, path::Path};
fn main() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let corpus = root.join("conformance");
    let out = root.join("bindings/flutter/example/assets");
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut session = Session::default();
    for name in ["horizontal", "vertical"] {
        let path = corpus.join(format!("corpus/smoke/japanese/{name}.html"));
        let html = fs::read_to_string(path)
            .map_err(|e| e.to_string())?
            .replace("../../../fonts/fonts.css", "fonts/fonts.css");
        let v = session
            .load(&html, &corpus, View::default())
            .map_err(|e| format!("{e:?}"))?;
        let snap = session.snapshot(v).map_err(|e| format!("{e:?}"))?;
        let body = &snap.text.body;
        let first = body.spans.first().ok_or("正文为空")?;
        let range = body.sentence(first.range.start).ok_or("缺少第一句")?;
        let layers = [Highlight {
            track: Track::Body,
            ranges: std::iter::once(range).collect(),
            color: [241, 177, 37, 92],
        }];
        let overlay = session
            .overlay_commands(v, &layers)
            .map_err(|e| format!("{e:?}"))?;
        let mut data = snap.metadata();
        data["overlay"] = serde_json::json!(overlay);
        fs::write(
            out.join(format!("{name}.png")),
            snap.png().map_err(|e| format!("{e:?}"))?,
        )
        .map_err(|e| e.to_string())?;
        fs::write(
            out.join(format!("{name}.json")),
            serde_json::to_vec(&data).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}
