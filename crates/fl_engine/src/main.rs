//! `fl-engine` 命令行：渲染 HTML 用例并导出 L1 布局树（`fl-tree/1`）与可选显示列表 JSON。
//!
//! ```text
//! fl-engine <用例.html> [--case-id <id>] [--out <l1.json>] [--display-list-out <dl.json>]
//!           [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
//!           [--matrix-injection layer|style-element|none] [--hyphen-data <目录>]
//! ```
//!
//! `--matrix-injection` 必须与生成参考答案的提取器一致：main 的 `extract.mjs`（#22 合入后）用 `layer`（默认），
//! #22 之前 main 版 `extract.mjs` 的写法是 `style-element`。`--hyphen-data` 指向 Chromium 的 `hyphen-data`
//! 目录（`hyph-<locale>.hyb`），不给则不做 `hyphens: auto` 自动断字。

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use fl_engine::style::MatrixInjection;
use fl_engine::{render_file, RenderOptions};

const USAGE: &str = "用法：
  fl-engine <用例.html> [--case-id <id>] [--out <l1.json>] [--display-list-out <dl.json>]
            [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
            [--matrix-injection layer|style-element|none] [--hyphen-data <目录>]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&argv) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
    }
}

fn run(argv: &[&str]) -> Result<(), String> {
    if argv.is_empty() || matches!(argv, ["-h" | "--help"]) {
        return Err(USAGE.to_owned());
    }

    let mut html_path: Option<&str> = None;
    let mut case_id: Option<String> = None;
    let mut out_path: Option<&str> = None;
    let mut dl_out_path: Option<&str> = None;
    let mut vw: f64 = 360.0;
    let mut vh: f64 = 640.0;
    let mut dpr: f64 = 2.0;
    let mut font_size: f64 = 16.0;
    let mut line_height = "normal".to_owned();
    let mut matrix_injection = MatrixInjection::Layer;
    let mut hyphen_data_dir: Option<std::path::PathBuf> = None;

    let mut i: usize = 0;
    while i < argv.len() {
        let a = argv[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= argv.len() {
                return Err(format!("{a} 缺少参数"));
            }
            *idx += 1;
            Ok(argv[*idx])
        };
        match a {
            "--case-id" => case_id = Some(next(&mut i)?.to_owned()),
            "--out" => out_path = Some(next(&mut i)?),
            "--display-list-out" => dl_out_path = Some(next(&mut i)?),
            "--viewport" => {
                let raw = next(&mut i)?;
                let (w, h) = raw
                    .split_once('x')
                    .ok_or_else(|| format!("--viewport 格式应为 WxH：{raw}"))?;
                vw = w.parse().map_err(|_| format!("视口宽非法：{raw}"))?;
                vh = h.parse().map_err(|_| format!("视口高非法：{raw}"))?;
            }
            "--dpr" => {
                let raw = next(&mut i)?;
                dpr = raw.parse().map_err(|_| format!("--dpr 非法：{raw}"))?;
            }
            "--font-size" => {
                let raw = next(&mut i)?;
                font_size = raw
                    .parse()
                    .map_err(|_| format!("--font-size 非法：{raw}"))?;
            }
            "--line-height" => line_height = next(&mut i)?.to_owned(),
            "--matrix-injection" => {
                let raw = next(&mut i)?;
                matrix_injection = MatrixInjection::parse(raw).ok_or_else(|| {
                    format!("--matrix-injection 只接受 layer / style-element / none：{raw}")
                })?;
            }
            "--hyphen-data" => hyphen_data_dir = Some(next(&mut i)?.into()),
            other if other.starts_with("--") => return Err(format!("未知参数：{other}\n{USAGE}")),
            other => {
                if html_path.is_some() {
                    return Err(USAGE.to_owned());
                }
                html_path = Some(other);
            }
        }
        i += 1;
    }

    let path = Path::new(html_path.ok_or_else(|| USAGE.to_owned())?);
    let resolved_case_id = case_id.unwrap_or_else(|| path.to_string_lossy().replace('\\', "/"));
    let opts = RenderOptions {
        case_id: resolved_case_id,
        viewport_width: vw,
        viewport_height: vh,
        device_pixel_ratio: dpr,
        font_size_px: font_size,
        line_height,
        matrix_injection,
        hyphen_data_dir,
    };

    let output = render_file(path, &opts)?;
    let dump_json = format!("{}\n", output.layout_dump.to_json());

    if let Some(p) = out_path {
        if let Some(parent) = Path::new(p).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        fs::write(p, &dump_json).map_err(|e| format!("写不了 {p}：{e}"))?;
    } else {
        print!("{dump_json}");
    }

    if let Some(p) = dl_out_path {
        if let Some(parent) = Path::new(p).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        let dl_json =
            serde_json::to_string_pretty(&output.display_list).expect("DisplayList 序列化不会失败");
        fs::write(p, format!("{dl_json}\n")).map_err(|e| format!("写不了 {p}：{e}"))?;
    }

    Ok(())
}
