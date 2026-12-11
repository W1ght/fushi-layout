//! `fl-conformance` 命令行。
//!
//! ```text
//! fl-conformance diff <参考.json> <被测.json> [--tolerance <px>]
//! fl-conformance coverage <conformance 目录>
//! fl-conformance ratchet check <基线 ratchet.json> <本次结果.json>
//! fl-conformance ratchet bump  <基线 ratchet.json> <本次结果.json>
//! ```
//! 退出码：0 通过，1 不通过，2 用法或输入错误。

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use fl_conformance::{coverage, diff, ratchet};
use fl_tree::LayoutDump;

const USAGE: &str = "用法：
  fl-conformance diff <参考.json> <被测.json> [--tolerance <px>]
  fl-conformance coverage <conformance 目录>
  fl-conformance ratchet check <基线.json> <结果.json>
  fl-conformance ratchet bump  <基线.json> <结果.json>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&argv) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(2)
        }
    }
}

fn read(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("读不到 {path}：{e}"))
}

fn run(argv: &[&str]) -> Result<bool, String> {
    match argv {
        ["-h" | "--help"] => {
            println!("{USAGE}");
            Ok(true)
        }
        ["diff", reference, actual, rest @ ..] => {
            let tolerance: f64 = match rest {
                [] => diff::DEFAULT_TOLERANCE,
                ["--tolerance", v] => {
                    let parsed: f64 = v.parse().map_err(|_| format!("容差不是数字：{v}"))?;
                    if !parsed.is_finite() || parsed < 0.0 {
                        return Err(format!("容差必须是有限非负数：{v}"));
                    }
                    parsed
                }
                _ => return Err(USAGE.to_owned()),
            };
            let r = LayoutDump::from_json(&read(reference)?)?;
            let a = LayoutDump::from_json(&read(actual)?)?;
            let mismatches = diff::compare(&r, &a, tolerance);
            println!(
                "{}",
                serde_json::to_string_pretty(&mismatches).expect("Mismatch 序列化不会失败")
            );
            if let Some(delta) = diff::max_rect_delta(&mismatches) {
                eprintln!(
                    "{} 处不一致（最大几何偏差 {delta:.4} px）",
                    mismatches.len()
                );
            } else {
                eprintln!("{} 处不一致", mismatches.len());
            }
            Ok(mismatches.is_empty())
        }
        ["coverage", dir] => {
            let errors = coverage::check_dir(Path::new(dir))?;
            for e in &errors {
                eprintln!("✗ {e}");
            }
            if errors.is_empty() {
                eprintln!("✓ 覆盖守卫通过（文字 + 词典格式）");
            }
            Ok(errors.is_empty())
        }
        ["ratchet", "check", baseline, results] => {
            let b = ratchet::Ratchet::from_json(&read(baseline)?)?;
            let r = ratchet::Ratchet::from_json(&read(results)?)?;
            let errors = ratchet::check(&b, &r);
            for e in &errors {
                eprintln!("✗ {e}");
            }
            if errors.is_empty() {
                eprintln!("✓ 通过率没有退步（{} 个格子）", b.cells.len());
            }
            Ok(errors.is_empty())
        }
        ["ratchet", "bump", baseline, results] => {
            let b = ratchet::Ratchet::from_json(&read(baseline)?)?;
            let r = ratchet::Ratchet::from_json(&read(results)?)?;
            let errors = ratchet::check(&b, &r);
            if !errors.is_empty() {
                for e in &errors {
                    eprintln!("✗ {e}");
                }
                eprintln!("有退步或非法结果，拒绝抬基线");
                return Ok(false);
            }
            fs::write(baseline, ratchet::bump(&b, &r).to_json())
                .map_err(|e| format!("写不了 {baseline}：{e}"))?;
            eprintln!("✓ 基线已更新");
            Ok(true)
        }
        _ => Err(USAGE.to_owned()),
    }
}
