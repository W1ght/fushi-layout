//! L2 掩码回归：≤ 约 4 物理像素宽的笔画 / 装饰线会整条落进字形边缘候选区，
//! 候选区内的颜色错误、缺字、装饰线错误必须仍能被发现（docs/conformance.md L2）。

use fl_conformance::pixel::{self, RgbaImage};
use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Rect, Size, TextRun, SCHEMA};

const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const RED: [u8; 4] = [255, 0, 0, 255];

fn solid(width: u32, height: u32, rgba: [u8; 4]) -> RgbaImage {
    let n = (width as usize) * (height as usize);
    RgbaImage::from_rgba(width, height, rgba.repeat(n)).unwrap()
}

fn fill(img: &mut RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32, rgba: [u8; 4]) {
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y as usize) * (img.width as usize) + (x as usize)) * 4;
            img.data[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
}

/// 40×40 视口、DPR 1，一个 24×24 的字素簇位于 (8, 8)。
fn dump_24() -> LayoutDump {
    let cluster_rect = Rect {
        x: 8.0,
        y: 8.0,
        width: 24.0,
        height: 24.0,
    };
    let full = Rect {
        x: 0.0,
        y: 0.0,
        width: 40.0,
        height: 40.0,
    };
    LayoutDump {
        schema: SCHEMA.to_owned(),
        meta: DumpMeta {
            engine: "chromium/test".to_owned(),
            case_id: "smoke/latin/basic.html".to_owned(),
            variant: "w40-h40-dpr1-f16-lhnormal".to_owned(),
            viewport: Size {
                width: 40.0,
                height: 40.0,
            },
            device_pixel_ratio: 1.0,
        },
        root: BoxNode {
            path: String::new(),
            tag: "html".to_owned(),
            rect: full,
            fragments: vec![],
            texts: vec![],
            children: vec![BoxNode {
                path: "0".to_owned(),
                tag: "body".to_owned(),
                rect: full,
                fragments: vec![],
                texts: vec![TextRun {
                    node_index: 0,
                    clusters: vec![Cluster {
                        offset: 0,
                        text: "l".to_owned(),
                        rects: vec![cluster_rect],
                    }],
                }],
                children: vec![],
            }],
        },
    }
}

/// 参考图：簇内一条 3px 宽黑色竖笔画 x∈[18,21)、y∈[10,30)。
fn thin_stroke_reference() -> RgbaImage {
    let mut img = solid(40, 40, WHITE);
    fill(&mut img, 18, 10, 21, 30, BLACK);
    img
}

#[test]
fn l2_rejects_thin_stroke_color_error() {
    let reference = thin_stroke_reference();
    let mut actual = reference.clone();
    fill(&mut actual, 18, 10, 21, 30, RED);
    let (rep, _, _) = pixel::compare_l2(&reference, &actual, &dump_24()).unwrap();
    assert!(!rep.passed, "3px 笔画黑→红是颜色错误，必须判失败：{rep:?}");
    // 整条笔画都应判失败，而不是只有中心列。
    assert_eq!(rep.failed_pixels, 3 * 20);
}

#[test]
fn l2_rejects_blank_actual_for_thin_stroke() {
    let reference = thin_stroke_reference();
    let actual = solid(40, 40, WHITE);
    let (rep, _, _) = pixel::compare_l2(&reference, &actual, &dump_24()).unwrap();
    assert!(!rep.passed, "被测图完全空白（缺字）必须判失败：{rep:?}");
    assert_eq!(rep.failed_pixels, 3 * 20);
}

#[test]
fn l2_rejects_underline_color_error_and_missing_underline_inside_cluster() {
    // 簇内 2px 高的黑色下划线 y∈[26,28)、x∈[10,30)。
    let mut reference = solid(40, 40, WHITE);
    fill(&mut reference, 10, 26, 30, 28, BLACK);

    let mut red = reference.clone();
    fill(&mut red, 10, 26, 30, 28, RED);
    let (rep_red, _, _) = pixel::compare_l2(&reference, &red, &dump_24()).unwrap();
    assert!(!rep_red.passed, "下划线黑→红必须判失败：{rep_red:?}");
    assert_eq!(rep_red.failed_pixels, 20 * 2);

    let missing = solid(40, 40, WHITE);
    let (rep_missing, _, _) = pixel::compare_l2(&reference, &missing, &dump_24()).unwrap();
    assert!(
        !rep_missing.passed,
        "下划线整条缺失必须判失败：{rep_missing:?}"
    );
    assert_eq!(rep_missing.failed_pixels, 20 * 2);
}

#[test]
fn l2_still_allows_plausible_aa_on_thin_stroke() {
    // 3px 笔画两侧各 1px 的抗锯齿过渡、以及笔画左缘列变浅（覆盖率变化 ≤ 1/2）应放行。
    let reference = thin_stroke_reference();
    let mut actual = reference.clone();
    fill(&mut actual, 17, 10, 18, 30, [200, 200, 200, 255]);
    fill(&mut actual, 21, 10, 22, 30, [190, 190, 190, 255]);
    fill(&mut actual, 18, 10, 19, 30, [60, 60, 60, 255]);
    let (rep, _, _) = pixel::compare_l2(&reference, &actual, &dump_24()).unwrap();
    assert!(rep.passed, "合理的边缘抗锯齿差异应放行：{rep:?}");
    assert_eq!(rep.masked_diff_pixels, 3 * 20);
}

#[test]
fn l2_rejects_png_size_not_matching_viewport_times_dpr() {
    let reference = solid(41, 40, WHITE);
    let err = pixel::compare_l2(&reference, &reference, &dump_24()).unwrap_err();
    assert!(err.contains("viewport"), "{err}");
}
