//! 子框架自引用：同一 URL（忽略片段）在从父框架到主框架的祖先链里至多出现一次
//! （Blink `NavigationRequest::IsSelfReferentialURL`），主文档计入祖先链。
use fl_engine::{
    dom::DomTree,
    frame::{Command, Frame},
    pipeline::{render_parsed_file_frame, render_parsed_frame, Axes},
    style::MatrixInjection,
    RenderOptions,
};
use std::path::Path;

fn options() -> RenderOptions {
    RenderOptions {
        case_id: "dict/mdx/iframe-content-self.html".into(),
        viewport_width: 360.,
        viewport_height: 640.,
        device_pixel_ratio: 1.,
        font_size_px: 16.,
        line_height: "normal".into(),
        matrix_injection: MatrixInjection::Layer,
        hyphen_data_dir: None,
        resource_root: Some(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../.."
        ))),
    }
}

/// 嵌入的子文档数：每个子文档在父帧里以内容盒裁剪开头（两种 iframe 的内容盒分别为 300×110、180×60）。
fn embedded(frame: &Frame) -> usize {
    frame
        .commands
        .iter()
        .filter(|c| {
            matches!(c, Command::Push { clip: Some(clip), .. }
                if [clip.rect.width, clip.rect.height] == [300., 110.]
                    || [clip.rect.width, clip.rect.height] == [180., 60.])
        })
        .count()
}

#[test]
fn main_document_counts_as_an_ancestor() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/corpus/dict/mdx/iframe-content-self.html");
    let html = std::fs::read_to_string(&path).unwrap();
    // 主文档计入：主文档的两个子框架加载自己，子框架里的同一 URL 已出现两次，被拦下。
    let (_, _, file) = render_parsed_file_frame(
        DomTree::parse_document(&html),
        &path,
        &options(),
        &Axes::default(),
        None,
    )
    .unwrap();
    assert_eq!(embedded(&file), 2);
    // 不知道主文档 URL 时多放行一层：两个子框架各自再嵌两个。
    let (_, _, plain) = render_parsed_frame(
        DomTree::parse_document(&html),
        path.parent().unwrap(),
        &options(),
        &Axes::default(),
    )
    .unwrap();
    assert_eq!(embedded(&plain), 6);
}
