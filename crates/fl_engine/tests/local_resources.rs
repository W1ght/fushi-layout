//! 本地资源限定在资源根之下（`RenderOptions::resource_root`，见 `fl_engine::local_resource`）：
//! 子框架文档只从资源根里加载，绝对路径、`file:///` URL 与 `../` 都逃不出去。
use std::path::{Path, PathBuf};

use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    pipeline::{render_parsed_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};

fn options(resource_root: Option<PathBuf>) -> RenderOptions {
    RenderOptions {
        case_id: "local-resources".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root,
    }
}

/// 嵌入的子文档数：子文档在父帧里以 180×60 的内容盒裁剪开头。
fn embedded(frame: &Frame) -> usize {
    frame
        .commands
        .iter()
        .filter(|c| {
            matches!(c, Command::Push { clip: Some(clip), .. }
                if [clip.rect.width, clip.rect.height] == [180., 60.])
        })
        .count()
}

fn frames_loaded(base: &Path, root: Option<PathBuf>, src: &str) -> usize {
    let html = format!(
        "<!doctype html><body style='margin:0'><iframe src=\"{src}\" \
         style='width:180px;height:60px;border:0'></iframe></body>"
    );
    let (_, _, frame) = render_parsed_frame(
        DomTree::parse_document(&html),
        base,
        &options(root),
        &Axes::default(),
    )
    .unwrap();
    embedded(&frame)
}

#[test]
fn subframes_load_only_from_the_resource_root() {
    let dir = std::env::temp_dir().join(format!("fl_local_frames_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("book/text")).unwrap();
    let page = "<!doctype html><p style='margin:0'>x</p>";
    std::fs::write(dir.join("book/text/inner.html"), page).unwrap();
    std::fs::write(dir.join("book/side.html"), page).unwrap();
    std::fs::write(dir.join("outside.html"), page).unwrap();
    let base = dir.join("book/text");
    let outside = dir.join("outside.html");
    let outside_abs = outside.to_string_lossy().replace('\\', "/");

    // 缺省资源根是基准目录：同目录的子文档照常加载，`../` 与绝对路径都不加载。
    assert_eq!(frames_loaded(&base, None, "inner.html"), 1);
    assert_eq!(frames_loaded(&base, None, "../side.html"), 0);
    assert_eq!(frames_loaded(&base, None, &outside_abs), 0);
    assert_eq!(
        frames_loaded(
            &base,
            None,
            &format!("file:///{}", outside_abs.trim_start_matches('/'))
        ),
        0
    );
    // 资源根放宽到书根：书内的上级目录可以加载，书外的仍然不行。
    let book = Some(dir.join("book"));
    assert_eq!(frames_loaded(&base, book.clone(), "../side.html"), 1);
    assert_eq!(frames_loaded(&base, book.clone(), "../../outside.html"), 0);
    assert_eq!(frames_loaded(&base, book, &outside_abs), 0);
    let _ = std::fs::remove_dir_all(&dir);
}
