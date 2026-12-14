use std::fs;
use std::process::Command;

use fl_conformance::pixel::{self, RgbaImage};
use fl_tree::{BoxNode, Cluster, DumpMeta, LayoutDump, Rect, Size, TextRun, SCHEMA};

fn make_solid_image(width: u32, height: u32, rgba: [u8; 4]) -> RgbaImage {
    let mut data = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for _ in 0..((width as usize) * (height as usize)) {
        data.extend_from_slice(&rgba);
    }
    RgbaImage::from_rgba(width, height, data).unwrap()
}

fn fill_rect(img: &mut RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32, rgba: [u8; 4]) {
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = ((y as usize) * (img.width as usize) + (x as usize)) * 4;
            img.data[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
}

/// `viewport` 是正方形视口的 CSS 边长；截图物理尺寸 = `viewport × dpr`。
fn dump_with_cluster(dpr: f64, viewport: f64, rect: Rect) -> LayoutDump {
    LayoutDump {
        schema: SCHEMA.to_owned(),
        meta: DumpMeta {
            engine: "chromium/test".to_owned(),
            case_id: "smoke/latin/basic.html".to_owned(),
            variant: format!("w{viewport}-h{viewport}-dpr{dpr}-f16-lhnormal"),
            viewport: Size {
                width: viewport,
                height: viewport,
            },
            device_pixel_ratio: dpr,
        },
        root: BoxNode {
            path: String::new(),
            tag: "html".to_owned(),
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 40.0,
                height: 40.0,
            },
            fragments: vec![],
            texts: vec![],
            children: vec![BoxNode {
                path: "0".to_owned(),
                tag: "body".to_owned(),
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 40.0,
                    height: 40.0,
                },
                fragments: vec![],
                texts: vec![TextRun {
                    node_index: 0,
                    clusters: vec![Cluster {
                        offset: 0,
                        text: "H".to_owned(),
                        rects: vec![rect],
                    }],
                }],
                children: vec![],
            }],
        },
    }
}

#[test]
fn l2_allows_glyph_edge_aa_but_rejects_background_and_solid_interior_diffs() {
    let white = [255, 255, 255, 255];
    let black = [0, 0, 0, 255];
    // 参考端该像素全空（白），被测端覆盖率约 0.29：在 L2_MAX_COVERAGE_DELTA 之内的抗锯齿差异。
    let gray_aa = [180, 180, 180, 255];
    let red = [255, 0, 0, 255];

    // 40x40 画布，字素簇覆盖 [8..32, 8..32]，内部画一个 12x12 的实心黑色「笔画方块」[14..26, 14..26]。
    let mut reference = make_solid_image(40, 40, white);
    fill_rect(&mut reference, 14, 14, 26, 26, black);
    let dump = dump_with_cluster(
        1.0,
        40.0,
        Rect {
            x: 8.0,
            y: 8.0,
            width: 24.0,
            height: 24.0,
        },
    );

    // 1. 仅改变笔画轮廓边缘（x=13, y=18，紧贴实心黑块外侧 1px）模拟抗锯齿差异 → L2 应通过。
    let mut aa_actual = reference.clone();
    fill_rect(&mut aa_actual, 13, 18, 14, 22, gray_aa);
    let (rep_aa, diff_aa, _mask) = pixel::compare_l2(&reference, &aa_actual, &dump).unwrap();
    assert!(rep_aa.passed, "字形边缘抗锯齿差异应允许：{rep_aa:?}");
    assert_eq!(rep_aa.failed_pixels, 0);
    assert_eq!(rep_aa.masked_diff_pixels, 4);
    assert_eq!(diff_aa.pixel(13, 18), [56, 189, 248, 255]);

    // 2. 改变笔画实心内部中心像素（(20, 20)，距边缘 > 1px）→ 颜色错误，必须失败！
    let mut bad_interior = reference.clone();
    fill_rect(&mut bad_interior, 20, 20, 21, 21, red);
    let (rep_int, diff_int, _) = pixel::compare_l2(&reference, &bad_interior, &dump).unwrap();
    assert!(!rep_int.passed, "笔画纯色内部颜色错误必须判失败");
    assert_eq!(rep_int.failed_pixels, 1);
    assert_eq!(rep_int.max_failed_channel_delta, 255);
    assert_eq!(diff_int.pixel(20, 20), [255, 0, 85, 255]);

    // 3. 改变字素簇内远离字形的平色背景（(9, 9)）→ 必须失败！
    let mut bad_cluster_bg = reference.clone();
    fill_rect(&mut bad_cluster_bg, 9, 9, 10, 10, [250, 250, 250, 255]);
    let (rep_cbg, _, _) = pixel::compare_l2(&reference, &bad_cluster_bg, &dump).unwrap();
    assert!(!rep_cbg.passed, "字素簇内平色背景区必须零差异");
    assert_eq!(rep_cbg.failed_pixels, 1);

    // 4. 改变字素簇外部区域（(2, 2)，如边框/页面背景）→ 必须失败！
    let mut bad_outer = reference.clone();
    fill_rect(&mut bad_outer, 2, 2, 3, 3, [254, 255, 255, 255]);
    let (rep_out, _, _) = pixel::compare_l2(&reference, &bad_outer, &dump).unwrap();
    assert!(!rep_out.passed, "字素簇外部像素必须零差异");
    assert_eq!(rep_out.failed_pixels, 1);
    assert_eq!(rep_out.max_failed_channel_delta, 1);
}

#[test]
fn l2_scales_cluster_rects_by_dpr_and_l3_requires_exact_equality() {
    let white = [255, 255, 255, 255];
    let black = [0, 0, 0, 255];
    let gray = [128, 128, 128, 255];

    // DPR=2 时 CSS 矩形 (5, 5, 10, 10) 对应物理像素 [10..30, 10..30]。
    let mut reference = make_solid_image(40, 40, white);
    fill_rect(&mut reference, 14, 14, 26, 26, black);
    let dump = dump_with_cluster(
        2.0,
        20.0,
        Rect {
            x: 5.0,
            y: 5.0,
            width: 10.0,
            height: 10.0,
        },
    );

    let mut actual = reference.clone();
    fill_rect(&mut actual, 13, 16, 14, 18, gray);

    let (l2_rep, _, _) = pixel::compare_l2(&reference, &actual, &dump).unwrap();
    assert!(l2_rep.passed);

    // L3 规范自测必须严格零容差，哪怕 1 个抗锯齿像素不同也要判红。
    let (l3_rep, _) = pixel::compare_l3_exact(&reference, &actual).unwrap();
    assert!(!l3_rep.passed);
    assert_eq!(l3_rep.failed_pixels, 2);

    let (l3_same, _) = pixel::compare_l3_exact(&reference, &reference).unwrap();
    assert!(l3_same.passed);
    assert_eq!(l3_same.failed_pixels, 0);
}

#[test]
fn png_roundtrip_and_cli_pixel_diff_end_to_end() {
    let tmp = std::env::temp_dir().join(format!("fl-pixel-diff-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let mut reference = make_solid_image(32, 32, [255, 255, 255, 255]);
    fill_rect(&mut reference, 10, 10, 22, 22, [0, 0, 0, 255]);
    let mut actual_aa = reference.clone();
    fill_rect(&mut actual_aa, 9, 14, 10, 18, [170, 170, 170, 255]);
    let mut actual_bad = reference.clone();
    fill_rect(&mut actual_bad, 1, 1, 2, 2, [0, 0, 255, 255]);

    // 截图按 extract.mjs 约定放在 …/<case_id 去 .html>/<variant>.png，CLI 据此核对用例。
    let case_png = "smoke/latin/basic/w32-h32-dpr1-f16-lhnormal.png";
    let ref_png = tmp.join("ref").join(case_png);
    let aa_png = tmp.join("aa").join(case_png);
    let bad_png = tmp.join("bad").join(case_png);
    let wrong_case_png = tmp.join("aa/smoke/latin/other/w32-h32-dpr1-f16-lhnormal.png");
    let layout_json = tmp.join("layout.json");
    let diff_png = tmp.join("diff.png");
    let mask_png = tmp.join("mask.png");

    reference.write_png(&ref_png).unwrap();
    actual_aa.write_png(&aa_png).unwrap();
    actual_bad.write_png(&bad_png).unwrap();
    actual_aa.write_png(&wrong_case_png).unwrap();
    assert_eq!(RgbaImage::read_png(&ref_png).unwrap(), reference);

    let dump = dump_with_cluster(
        1.0,
        32.0,
        Rect {
            x: 6.0,
            y: 6.0,
            width: 20.0,
            height: 20.0,
        },
    );
    fs::write(&layout_json, dump.to_json()).unwrap();

    let bin = env!("CARGO_BIN_EXE_fl-conformance");

    // L2：边缘 AA 差异应退出 0，并成功输出 diff.png 与 mask.png。
    let l2_ok = Command::new(bin)
        .args([
            "pixel-diff",
            ref_png.to_str().unwrap(),
            aa_png.to_str().unwrap(),
            "--layout",
            layout_json.to_str().unwrap(),
            "--diff-out",
            diff_png.to_str().unwrap(),
            "--mask-out",
            mask_png.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(l2_ok.success());
    assert!(diff_png.exists());
    assert!(mask_png.exists());
    assert_eq!(RgbaImage::read_png(&mask_png).unwrap().width, 32);

    // L2：背景差异应退出 1。
    let l2_fail = Command::new(bin)
        .args([
            "pixel-diff",
            ref_png.to_str().unwrap(),
            bad_png.to_str().unwrap(),
            "--layout",
            layout_json.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert_eq!(l2_fail.code(), Some(1));

    // L3：边缘 AA 差异应退出 1，同图应退出 0。
    let l3_fail = Command::new(bin)
        .args([
            "pixel-diff",
            ref_png.to_str().unwrap(),
            aa_png.to_str().unwrap(),
            "--exact",
        ])
        .status()
        .unwrap();
    assert_eq!(l3_fail.code(), Some(1));

    let l3_ok = Command::new(bin)
        .args([
            "pixel-diff",
            ref_png.to_str().unwrap(),
            ref_png.to_str().unwrap(),
            "--exact",
        ])
        .status()
        .unwrap();
    assert!(l3_ok.success());

    // 参数互斥错误应退出 2。
    let bad_args = Command::new(bin)
        .args([
            "pixel-diff",
            ref_png.to_str().unwrap(),
            aa_png.to_str().unwrap(),
            "--exact",
            "--layout",
            layout_json.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert_eq!(bad_args.code(), Some(2));

    // L2 容差不开放命令行放宽：--edge-radius 已不存在，应按未知参数退出 2。
    let widen = Command::new(bin)
        .args([
            "pixel-diff",
            ref_png.to_str().unwrap(),
            aa_png.to_str().unwrap(),
            "--layout",
            layout_json.to_str().unwrap(),
            "--edge-radius",
            "8",
        ])
        .status()
        .unwrap();
    assert_eq!(widen.code(), Some(2));

    // 被测截图属于另一个用例（与转储 case_id 不符）应报错退出 2，而不是静默错位比对。
    let wrong_case = Command::new(bin)
        .args([
            "pixel-diff",
            ref_png.to_str().unwrap(),
            wrong_case_png.to_str().unwrap(),
            "--layout",
            layout_json.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert_eq!(wrong_case.code(), Some(2));

    let _ = fs::remove_dir_all(&tmp);
}
