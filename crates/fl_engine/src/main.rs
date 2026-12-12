//! `fl-engine` 命令行：渲染 HTML 用例并导出 L1 布局树（`fl-tree/1`）与可选显示列表 JSON，
//! 或运行 `line-breaks` 子命令批量导出断行点供探针与 Chromium 比对。
//!
//! ```text
//! fl-engine <用例.html> [--case-id <id>] [--out <l1.json>] [--display-list-out <dl.json>]
//!           [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
//!           [--matrix-injection layer|style-element|none] [--hyphen-data <目录>]
//! fl-engine line-breaks [--input <cases.tsv>]
//! ```
//!
//! `--matrix-injection` 必须与生成参考答案的提取器一致：main 的 `extract.mjs`（#22 合入后）用 `layer`（默认），
//! #22 之前 main 版 `extract.mjs` 的写法是 `style-element`。`--hyphen-data` 指向 Chromium 的 `hyphen-data`
//! 目录（`hyph-<locale>.hyb`），不给则不做 `hyphens: auto` 自动断字。

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::ExitCode;

use fl_engine::style::{LineBreak, MatrixInjection, WhiteSpace, WordBreak};
use fl_engine::text::line_break_opportunities_with_white_space;
use fl_engine::{render_file, RenderOptions};

const USAGE: &str = "用法：
  fl-engine <用例.html> [--case-id <id>] [--out <l1.json>] [--display-list-out <dl.json>]
            [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
            [--matrix-injection layer|style-element|none] [--hyphen-data <目录>]
  fl-engine line-breaks [--input <cases.tsv>] [--with-white-space]";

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
    if argv[0] == "line-breaks" {
        return run_line_breaks(&argv[1..]);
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

/// 解析 `line-breaks` 子命令并按 TSV（`lang\tline-break\tword-break\ttext` 或可选
/// `lang\tline-break\tword-break\twhite-space\ttext`）逐行输出断行标量下标。
fn run_line_breaks(argv: &[&str]) -> Result<(), String> {
    let mut input_path: Option<&str> = None;
    let mut has_white_space_col = false;
    let mut i = 0;
    while i < argv.len() {
        match argv[i] {
            "--input" => {
                if i + 1 >= argv.len() {
                    return Err("--input 缺少参数".to_owned());
                }
                i += 1;
                input_path = Some(argv[i]);
            }
            "--with-white-space" => has_white_space_col = true,
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("line-breaks 未知参数：{other}\n{USAGE}")),
        }
        i += 1;
    }

    let reader: Box<dyn BufRead> = match input_path {
        Some(p) => {
            let file = fs::File::open(p).map_err(|e| format!("读不到 {p}：{e}"))?;
            Box::new(BufReader::new(file))
        }
        None => Box::new(BufReader::new(io::stdin())),
    };

    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    for (line_no, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| format!("读取第 {} 行失败：{e}", line_no + 1))?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let col_count = if has_white_space_col { 5 } else { 4 };
        let mut fields = line.splitn(col_count, '\t');
        let lang_raw = fields
            .next()
            .ok_or_else(|| format!("第 {} 行缺少 lang 列", line_no + 1))?;
        let lb_raw = fields
            .next()
            .ok_or_else(|| format!("第 {} 行缺少 line-break 列", line_no + 1))?;
        let wb_raw = fields
            .next()
            .ok_or_else(|| format!("第 {} 行缺少 word-break 列", line_no + 1))?;
        let ws = if has_white_space_col {
            let ws_raw = fields
                .next()
                .ok_or_else(|| format!("第 {} 行缺少 white-space 列", line_no + 1))?;
            match ws_raw {
                "normal" => WhiteSpace::Normal,
                "nowrap" => WhiteSpace::Nowrap,
                "pre" => WhiteSpace::Pre,
                "pre-wrap" => WhiteSpace::PreWrap,
                "pre-line" => WhiteSpace::PreLine,
                "break-spaces" => WhiteSpace::BreakSpaces,
                other => return Err(format!("第 {} 行未知 white-space：{other}", line_no + 1)),
            }
        } else {
            WhiteSpace::Normal
        };
        let text = fields
            .next()
            .ok_or_else(|| format!("第 {} 行缺少 text 列", line_no + 1))?;

        let lang = if lang_raw.is_empty() {
            None
        } else {
            Some(lang_raw)
        };
        let lb = match lb_raw {
            "auto" => LineBreak::Auto,
            "normal" => LineBreak::Normal,
            "strict" => LineBreak::Strict,
            "loose" => LineBreak::Loose,
            "anywhere" => LineBreak::Anywhere,
            other => return Err(format!("第 {} 行未知 line-break：{other}", line_no + 1)),
        };
        let wb = match wb_raw {
            "normal" => WordBreak::Normal,
            "break-all" => WordBreak::BreakAll,
            "keep-all" => WordBreak::KeepAll,
            other => return Err(format!("第 {} 行未知 word-break：{other}", line_no + 1)),
        };

        let byte_to_char: BTreeMap<usize, usize> = text
            .char_indices()
            .enumerate()
            .map(|(char_idx, (byte_idx, _))| (byte_idx, char_idx))
            .collect();
        let breaks = line_break_opportunities_with_white_space(text, lb, wb, ws, lang);
        let indices: Vec<String> = breaks
            .into_iter()
            .filter(|&b| b > 0 && b < text.len())
            .filter_map(|b| byte_to_char.get(&b).map(usize::to_string))
            .collect();
        writeln!(out, "{}", indices.join(","))
            .map_err(|e| format!("写出第 {} 行失败：{e}", line_no + 1))?;
    }
    out.flush().map_err(|e| format!("刷新输出失败：{e}"))?;
    Ok(())
}
