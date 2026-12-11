//! `fl-conformance` 命令行。
//!
//! ```text
//! fl-conformance diff <参考.json> <被测.json> [--tolerance <px>]
//! fl-conformance coverage <conformance 目录>
//! fl-conformance matrix <matrix.toml> [--core-only] [--active-dims] [--json]
//! fl-conformance batch <corpus 目录> <参考目录> <被测目录> [选项]
//! fl-conformance fuzz generate <输出目录> [--script <文字|all>] [--count <N>] [--seed <S>] [--fonts-css <相对路径>]
//! fl-conformance fuzz reduce <失败用例.html> --cmd <校验命令> [--out <最小用例.html>] [--archive-corpus <corpus 目录>]
//! fl-conformance ratchet check <基线 ratchet.json> <本次结果.json>
//! fl-conformance ratchet bump  <基线 ratchet.json> <本次结果.json>
//! ```
//! 退出码：0 通过，1 不通过，2 用法或输入错误。

use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};

use fl_conformance::{coverage, diff, fuzz, matrix, ratchet, runner};
use fl_tree::LayoutDump;

const USAGE: &str = "用法：
  fl-conformance diff <参考.json> <被测.json> [--tolerance <px>]
  fl-conformance coverage <conformance 目录>
  fl-conformance matrix <matrix.toml> [--core-only] [--active-dims] [--json]
  fl-conformance batch <corpus 目录> <参考目录> <被测目录> [--matrix <matrix.toml>] [--core-only] [--active-dims] [--variant <id>] [--scope <语料子目录或用例>]... [--baseline <ratchet.json>] [--tolerance <px>] [--ratchet-out <结果.json>] [--report-out <报告.json>]
  fl-conformance fuzz generate <输出目录> [--script <文字|all>] [--count <N>] [--seed <S>] [--fonts-css <相对路径>]
  fl-conformance fuzz reduce <失败用例.html> --cmd <校验命令> [--out <最小用例.html>] [--archive-corpus <corpus 目录>]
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
        ["matrix", path, rest @ ..] => run_matrix(path, rest),
        ["batch", corpus_dir, ref_dir, actual_dir, rest @ ..] => {
            run_batch(corpus_dir, ref_dir, actual_dir, rest)
        }
        ["fuzz", "generate", out_dir, rest @ ..] => run_fuzz_generate(out_dir, rest),
        ["fuzz", "reduce", input_html, rest @ ..] => run_fuzz_reduce(input_html, rest),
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

fn run_matrix(path: &str, rest: &[&str]) -> Result<bool, String> {
    let mut core_only = false;
    let mut active_dims = false;
    let mut as_json = false;
    for &arg in rest {
        match arg {
            "--core-only" => core_only = true,
            "--active-dims" => active_dims = true,
            "--json" => as_json = true,
            _ => return Err(USAGE.to_owned()),
        }
    }
    let config = matrix::MatrixConfig::from_toml(&read(path)?)?;
    let mut variants = matrix::expand(&config, core_only)?;
    if active_dims {
        variants = matrix::dedup_active_extract(&variants);
    }
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&variants).expect("ExpandedVariant 序列化不会失败")
        );
    } else {
        for v in &variants {
            let id = if active_dims { &v.extract_id } else { &v.id };
            println!("{id}");
        }
    }
    eprintln!("共展开 {} 个矩阵组合", variants.len());
    Ok(true)
}

fn run_batch(
    corpus_dir: &str,
    ref_dir: &str,
    actual_dir: &str,
    rest: &[&str],
) -> Result<bool, String> {
    let mut matrix_path: Option<&str> = None;
    let mut core_only = false;
    let mut active_dims = false;
    let mut explicit_variants: Vec<String> = Vec::new();
    let mut scopes: Vec<std::path::PathBuf> = Vec::new();
    let mut baseline_path: Option<&str> = None;
    let mut tolerance: f64 = diff::DEFAULT_TOLERANCE;
    let mut ratchet_out: Option<&str> = None;
    let mut report_out: Option<&str> = None;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--matrix" => matrix_path = Some(next(&mut i)?),
            "--core-only" => core_only = true,
            "--active-dims" => active_dims = true,
            "--variant" => explicit_variants.push(next(&mut i)?.to_owned()),
            "--scope" => scopes.push(std::path::PathBuf::from(next(&mut i)?)),
            "--baseline" => baseline_path = Some(next(&mut i)?),
            "--tolerance" => {
                let raw = next(&mut i)?;
                let parsed: f64 = raw.parse().map_err(|_| format!("容差不是数字：{raw}"))?;
                if !parsed.is_finite() || parsed < 0.0 {
                    return Err(format!("容差必须是有限非负数：{raw}"));
                }
                tolerance = parsed;
            }
            "--ratchet-out" => ratchet_out = Some(next(&mut i)?),
            "--report-out" => report_out = Some(next(&mut i)?),
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    if let Some(mp) = matrix_path {
        let config = matrix::MatrixConfig::from_toml(&read(mp)?)?;
        let mut variants = matrix::expand(&config, core_only)?;
        if active_dims {
            variants = matrix::dedup_active_extract(&variants);
        }
        for v in variants {
            explicit_variants.push(if active_dims { v.extract_id } else { v.id });
        }
    }
    let mut seen_variants = std::collections::BTreeSet::<String>::new();
    explicit_variants.retain(|v| seen_variants.insert(v.clone()));

    let baseline = match baseline_path {
        Some(bp) => Some(ratchet::Ratchet::from_json(&read(bp)?)?),
        None => None,
    };
    let cases = runner::discover_cases_in(Path::new(corpus_dir), &scopes)?;
    if cases.is_empty() {
        return Err(format!("语料目录 {corpus_dir} 下没有找到任何 .html 用例"));
    }

    let report = runner::run_batch(
        &cases,
        &explicit_variants,
        Path::new(ref_dir),
        Path::new(actual_dir),
        tolerance,
        baseline.as_ref(),
    )?;

    if let Some(out_path) = ratchet_out {
        if let Some(parent) = Path::new(out_path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        fs::write(out_path, report.ratchet.to_json())
            .map_err(|e| format!("写不了 {out_path}：{e}"))?;
    }

    let report_json = serde_json::to_string_pretty(&report).expect("BatchReport 序列化不会失败");
    if let Some(out_path) = report_out {
        if let Some(parent) = Path::new(out_path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        fs::write(out_path, format!("{report_json}\n"))
            .map_err(|e| format!("写不了 {out_path}：{e}"))?;
    } else {
        println!("{report_json}");
    }

    for e in &report.case_errors {
        eprintln!("✗ {}：{}", e.case_id, e.error);
    }
    eprintln!(
        "{}/{} 个（用例 × 组合）通过，{} 处失败，{} 个用例级失败（汇总 {} 个格子）",
        report.passed_runs,
        report.total_runs,
        report.failed_runs,
        report.case_errors.len(),
        report.ratchet.cells.len()
    );
    Ok(report.is_success())
}

fn run_fuzz_generate(out_dir: &str, rest: &[&str]) -> Result<bool, String> {
    let mut script_arg = "all";
    let mut count: usize = 1;
    let mut seed: u64 = 1;
    let mut fonts_css = "../../../fonts/fonts.css";

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--script" => script_arg = next(&mut i)?,
            "--count" => {
                let raw = next(&mut i)?;
                count = raw
                    .parse()
                    .map_err(|_| format!("--count 必须是正整数：{raw}"))?;
                if count == 0 {
                    return Err("--count 必须大于 0".to_owned());
                }
            }
            "--seed" => {
                let raw = next(&mut i)?;
                seed = raw
                    .parse()
                    .map_err(|_| format!("--seed 必须是非负整数：{raw}"))?;
            }
            "--fonts-css" => fonts_css = next(&mut i)?,
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    let scripts: Vec<&str> = if script_arg == "all" {
        fuzz::T0_SCRIPTS.to_vec()
    } else {
        vec![script_arg]
    };

    let base = Path::new(out_dir);
    let mut generated: Vec<String> = Vec::new();
    for script in scripts {
        let dir = base.join(script);
        fs::create_dir_all(&dir).map_err(|e| format!("创建目录 {} 失败：{e}", dir.display()))?;
        for offset in 0..count {
            let cur_seed = seed.wrapping_add(offset as u64);
            let case = fuzz::generate_case(script, cur_seed, fonts_css)?;
            let path = dir.join(format!("fuzz-{cur_seed}.html"));
            fs::write(&path, &case.html).map_err(|e| format!("写不了 {}：{e}", path.display()))?;
            generated.push(path.to_string_lossy().into_owned());
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&generated).expect("路径列表序列化不会失败")
    );
    eprintln!("✓ 已生成 {} 个模糊用例", generated.len());
    Ok(true)
}

fn run_fuzz_reduce(input_html: &str, rest: &[&str]) -> Result<bool, String> {
    let mut cmd_template: Option<&str> = None;
    let mut out_path: Option<&str> = None;
    let mut archive_corpus: Option<&str> = None;

    let mut i: usize = 0;
    while i < rest.len() {
        let flag = rest[i];
        let next = |idx: &mut usize| -> Result<&str, String> {
            if *idx + 1 >= rest.len() {
                return Err(format!("{flag} 缺少参数"));
            }
            *idx += 1;
            Ok(rest[*idx])
        };
        match flag {
            "--cmd" => cmd_template = Some(next(&mut i)?),
            "--out" => out_path = Some(next(&mut i)?),
            "--archive-corpus" => archive_corpus = Some(next(&mut i)?),
            _ => return Err(USAGE.to_owned()),
        }
        i += 1;
    }

    let template =
        cmd_template.ok_or_else(|| "fuzz reduce 必须提供 --cmd <校验命令>".to_owned())?;
    let original = read(input_html)?;
    let tmp_dir = std::env::temp_dir().join(format!("fl-fuzz-reduce-{}", std::process::id()));
    fs::create_dir_all(&tmp_dir)
        .map_err(|e| format!("创建临时目录 {} 失败：{e}", tmp_dir.display()))?;
    let candidate_file = tmp_dir.join("candidate.html");

    let report_res = fuzz::reduce_html(&original, |candidate| {
        if fs::write(&candidate_file, candidate).is_err() {
            return false;
        }
        let file_str = candidate_file.to_string_lossy();
        let command_line = if template.contains("{file}") {
            template.replace("{file}", &file_str)
        } else {
            format!("{template} \"{file_str}\"")
        };
        let status = run_shell_command(&command_line);
        // 非 0 退出码表示该候选仍复现对照失败。
        status.is_ok_and(|s| !s.success())
    });
    let _ = fs::remove_dir_all(&tmp_dir);
    let report = report_res?;

    if let Some(out) = out_path {
        if let Some(parent) = Path::new(out).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
            }
        }
        fs::write(out, &report.minimized_html).map_err(|e| format!("写不了 {out}：{e}"))?;
    }
    if let Some(corpus) = archive_corpus {
        let dir = Path::new(corpus).join("fuzz").join(&report.inferred_script);
        fs::create_dir_all(&dir).map_err(|e| format!("创建目录 {} 失败：{e}", dir.display()))?;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in report.minimized_html.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let archived = dir.join(format!("reduced-{h:016x}.html"));
        fs::write(&archived, &report.minimized_html)
            .map_err(|e| format!("归档失败 {}：{e}", archived.display()))?;
        eprintln!("✓ 已归档最小复现至 {}", archived.display());
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("ReduceReport 序列化不会失败")
    );
    eprintln!(
        "✓ 缩减完成：{} → {} 字节（{} → {} 行，调用校验 {} 次，归类 {}/{}）",
        report.original_bytes,
        report.minimized_bytes,
        report.original_lines,
        report.minimized_lines,
        report.oracle_calls,
        report.inferred_script,
        report.inferred_features.join(",")
    );
    Ok(true)
}

#[cfg(windows)]
fn run_shell_command(command_line: &str) -> std::io::Result<std::process::ExitStatus> {
    use std::os::windows::process::CommandExt;
    Command::new("cmd").arg("/C").raw_arg(command_line).status()
}

#[cfg(not(windows))]
fn run_shell_command(command_line: &str) -> std::io::Result<std::process::ExitStatus> {
    Command::new("sh").args(["-c", command_line]).status()
}
