//! 成对运行参考端与被测端：对同一个 HTML 用例各产出一份 fl-tree/2 转储，再用 [`crate::diff`] 比对。
//!
//! fuzz 流水线（issue #7）与本地词典对照（issue #21）共用这一层，保证两处对「成功 / 单条失败 /
//! 工具错误」的划分完全一致。
//!
//! ## 外部命令退出码约定
//!
//! 参考端自定义命令与被测端命令一致：
//!
//! | 退出码 | 含义 |
//! |---|---|
//! | 0 | 成功，转储已写到 `{out}` |
//! | 1 | 该用例给不出结果（参考端：字体回退等不可信；被测端：引擎报告无法排版），按单条结果计入 |
//! | 其他 / 被信号终止 / 启动失败 / 退出 0 却没写出合法转储 | 工具错误：调用方必须中止，不能当成用例结果 |
//!
//! 内置参考端直接调用 `conformance/reference/extract.mjs`（每次只喂一个用例）。它对「有用例失败」退出 1
//! 并打印 `N/M 个用例成功` 汇总行；浏览器启动失败等环境问题同样退出 1 但没有汇总行，据此归为工具错误。
//!
//! ## 命令模板
//!
//! 占位符：`{html}`（用例绝对路径）、`{out}`（要写出的转储路径）、`{case_root}`、`{case_id}`、
//! `{variant}`（后两个只在参考端转储已知后才有，供被测端写出一致的 `meta`）。替换时按平台加引号，
//! 路径里有空格也安全；模板里给占位符再包一层引号（`"{html}"`）会被识别并去掉，不会双重加引号。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use fl_tree::LayoutDump;

use crate::tool_path;

use crate::diff::{self, Mismatch};

/// 工具错误：外部命令崩溃、用法错误、契约被违反。`summary` 不含任何用例路径或内容，
/// 可以安全地出现在对外报告里；`detail` 是子进程输出等诊断信息，只适合本机排错。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    pub summary: String,
    pub detail: String,
}

impl ToolError {
    fn new(summary: impl Into<String>, detail: impl Into<String>) -> ToolError {
        ToolError {
            summary: summary.into(),
            detail: detail.into(),
        }
    }

    /// 含诊断细节的完整描述（可能含路径，只在本机终端使用）。
    pub fn full(&self) -> String {
        if self.detail.trim().is_empty() {
            self.summary.clone()
        } else {
            format!("{}\n{}", self.summary, self.detail.trim_end())
        }
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.summary)
    }
}

/// 参考端怎么跑。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    /// 内置：`node <script> [extra_args] --out <临时目录> --case-root <case_root> <用例>`。
    Extract {
        node: String,
        script: PathBuf,
        extra_args: Vec<String>,
    },
    /// 自定义命令模板（`{html}` `{out}` `{case_root}` `{case_id}`），退出码按模块文档约定。
    Command(String),
}

/// 单侧结果。
#[derive(Debug, Clone, PartialEq)]
pub enum SideResult {
    Dump(Box<LayoutDump>),
    /// 退出码 1：该用例这一侧给不出结果。
    Unavailable,
}

/// 一对提取的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum PairOutcome {
    /// 参考端给不出可信答案（字体回退、字体加载失败等）。
    ReferenceUnavailable,
    /// 被测端报告无法排版（退出码 1）。
    EngineFailed,
    /// 两端都有转储；空表示 L1 通过。
    Compared(Vec<Mismatch>),
}

/// 成对运行器。`work_dir` 只放中间转储，每次调用会清空其中的固定子路径。
#[derive(Debug, Clone, PartialEq)]
pub struct PairRunner {
    pub reference: Reference,
    pub engine_cmd: String,
    pub tolerance: f64,
    pub work_dir: PathBuf,
}

impl PairRunner {
    /// 对 `html` 跑参考端与被测端并比对。`case_root` 决定 `case_id`（`html` 相对它的路径），
    /// 与用例是否位于 `conformance/corpus` 无关。
    pub fn run(&self, html: &Path, case_root: &Path) -> Result<PairOutcome, ToolError> {
        let reference = match self.run_reference(html, case_root)? {
            SideResult::Dump(d) => d,
            SideResult::Unavailable => return Ok(PairOutcome::ReferenceUnavailable),
        };
        let actual = match self.run_engine(
            html,
            case_root,
            &reference.meta.case_id,
            &reference.meta.variant,
        )? {
            SideResult::Dump(d) => d,
            SideResult::Unavailable => return Ok(PairOutcome::EngineFailed),
        };
        Ok(PairOutcome::Compared(diff::compare(
            &reference,
            &actual,
            self.tolerance,
        )))
    }

    /// 只跑参考端。
    pub fn run_reference(&self, html: &Path, case_root: &Path) -> Result<SideResult, ToolError> {
        let html = absolute(html)?;
        let case_root = absolute(case_root)?;
        let case_id = case_id_for(&html, &case_root)?;
        prepare_dir(&self.work_dir)?;
        match &self.reference {
            Reference::Extract {
                node,
                script,
                extra_args,
            } => {
                let out_dir = self.work_dir.join("reference-out");
                reset_dir(&out_dir)?;
                // node 先解析成绝对路径（`--node` 可给绝对路径；裸名字按 tool_path 规则查找）。
                let node = tool_path::resolve_executable(node)
                    .map_err(|e| ToolError::new("参考端找不到 node", e))?;
                let output = Command::new(node)
                    .arg(script)
                    .args(extra_args)
                    .arg("--out")
                    .arg(&out_dir)
                    .arg("--case-root")
                    .arg(&case_root)
                    .arg(&html)
                    .output()
                    .map_err(|e| ToolError::new("参考端提取器启动失败", e.to_string()))?;
                match output.status.code() {
                    Some(0) => {
                        let json = single_json_in(&out_dir)?;
                        read_dump(&json, "参考端").map(|d| SideResult::Dump(Box::new(d)))
                    }
                    Some(1) if has_extract_summary(&output) => Ok(SideResult::Unavailable),
                    code => Err(ToolError::new(
                        format!("参考端提取器异常退出（退出码 {}）", code_label(code)),
                        output_text(&output),
                    )),
                }
            }
            Reference::Command(template) => {
                let out = self.work_dir.join("reference.json");
                remove_file_if_exists(&out)?;
                let line = fill_template(
                    template,
                    &[
                        ("html", &path_str(&html)),
                        ("out", &path_str(&out)),
                        ("case_root", &path_str(&case_root)),
                        ("case_id", &case_id),
                    ],
                );
                let output = run_shell(&line)
                    .map_err(|e| ToolError::new("参考端命令启动失败", e.to_string()))?;
                side_from_exit(&output, &out, "参考端")
            }
        }
    }

    /// 只跑被测端。`case_id` / `variant` 取自参考端转储，被测端必须原样写进自己的 `meta`。
    pub fn run_engine(
        &self,
        html: &Path,
        case_root: &Path,
        case_id: &str,
        variant: &str,
    ) -> Result<SideResult, ToolError> {
        let html = absolute(html)?;
        let case_root = absolute(case_root)?;
        prepare_dir(&self.work_dir)?;
        let out = self.work_dir.join("engine.json");
        remove_file_if_exists(&out)?;
        let line = fill_template(
            &self.engine_cmd,
            &[
                ("html", &path_str(&html)),
                ("out", &path_str(&out)),
                ("case_root", &path_str(&case_root)),
                ("case_id", case_id),
                ("variant", variant),
            ],
        );
        let mut command = shell_command(&line)
            .map_err(|e| ToolError::new("被测端命令启动失败", e.to_string()))?;
        if std::env::var_os(GLYPH_METRICS_ENV).is_none() {
            match &self.reference {
                // 参考答案由本机 Chrome（extract.mjs）在本轮生成，参考端平台就是本机。
                Reference::Extract { .. } => {
                    command.env(GLYPH_METRICS_ENV, local_reference_glyph_metrics());
                }
                // 自定义参考命令可能在别处生成参考答案，不按本机平台猜。
                Reference::Command(_) => {
                    return Err(ToolError::new(
                        "参考端是 --ref-cmd 自定义命令，无法推断被测端的字形度量后端",
                        "请设置环境变量 FL_GLYPH_METRICS=directwrite|freetype（Linux / Android 参考为 freetype，Windows 参考为 directwrite）",
                    ));
                }
            }
        }
        let output = command
            .output()
            .map_err(|e| ToolError::new("被测端命令启动失败", e.to_string()))?;
        side_from_exit(&output, &out, "被测端")
    }
}

/// fl-engine 读取的字形度量后端环境变量（见 `fl_engine::glyph_metrics`）。
const GLYPH_METRICS_ENV: &str = "FL_GLYPH_METRICS";

/// 本机 Chrome 生成的参考答案对应的字形度量后端。
///
/// 引擎默认后端与编译平台无关（固定为 FreeType）；而成对提取的参考端默认是本机的 `extract.mjs`，
/// 它的字体后端随本机平台变化：Windows 为 DirectWrite，Linux / Android 为 FreeType，macOS 的 CoreText
/// 未建模、沿用 DirectWrite 近似。只在参考端是本机 `extract.mjs` 时使用；调用方已设置 `FL_GLYPH_METRICS`
/// 时不覆盖，`--ref-cmd` 自定义参考且未设置时报错（见 [`PairRunner::run_engine`]）。这里按平台分支选的是
/// 「参考端」的后端，引擎自身的排版不随平台变化。
pub fn local_reference_glyph_metrics() -> &'static str {
    if cfg!(any(target_os = "linux", target_os = "android")) {
        "freetype"
    } else {
        "directwrite"
    }
}

/// `html` 相对 `case_root` 的路径（`/` 分隔）；不在其下视为用法错误。
pub fn case_id_for(html: &Path, case_root: &Path) -> Result<String, ToolError> {
    let rel = html
        .strip_prefix(case_root)
        .map_err(|_| ToolError::new("用例不在 case_root 之下", ""))?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() {
        return Err(ToolError::new("用例路径为空", ""));
    }
    Ok(parts.join("/"))
}

/// 按当前平台的 shell 规则给一个参数加引号。
#[cfg(windows)]
pub fn quote_arg(s: &str) -> String {
    // cmd.exe：双引号包裹；路径里不会出现双引号。
    format!("\"{}\"", s.replace('"', ""))
}

/// 按当前平台的 shell 规则给一个参数加引号。
#[cfg(not(windows))]
pub fn quote_arg(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// 用 `vars` 替换模板里的 `{名字}` 占位符，值一律按平台加引号；模板里已经包在
/// `"{名字}"` 或 `'{名字}'` 里的占位符会连同外层引号一起替换，避免双重引号。
pub fn fill_template(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (name, value) in vars {
        let quoted = quote_arg(value);
        let bare = format!("{{{name}}}");
        for wrapped in [format!("\"{bare}\""), format!("'{bare}'")] {
            out = out.replace(&wrapped, &quoted);
        }
        out = out.replace(&bare, &quoted);
    }
    out
}

/// 用平台 shell 执行一行命令，捕获输出（不直接打到终端，避免泄漏用例路径）。
pub fn run_shell(command_line: &str) -> std::io::Result<Output> {
    shell_command(command_line)?.output()
}

/// 用平台 shell 执行一行命令的 [`Command`]，调用方可再追加环境变量。
#[cfg(windows)]
fn shell_command(command_line: &str) -> std::io::Result<Command> {
    use std::os::windows::process::CommandExt;
    let mut command = Command::new(tool_path::shell().map_err(std::io::Error::other)?);
    command
        .arg("/D")
        .arg("/S")
        .arg("/C")
        .raw_arg(format!("\"{command_line}\""));
    Ok(command)
}

/// 用平台 shell 执行一行命令的 [`Command`]，调用方可再追加环境变量。
#[cfg(not(windows))]
fn shell_command(command_line: &str) -> std::io::Result<Command> {
    let mut command = Command::new(tool_path::shell().map_err(std::io::Error::other)?);
    command.args(["-c", command_line]);
    Ok(command)
}

/// 子进程的 stdout + stderr，用于工具错误的诊断细节。
pub fn output_text(output: &Output) -> String {
    let mut s = String::from_utf8_lossy(&output.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&output.stderr));
    s
}

fn code_label(code: Option<i32>) -> String {
    code.map_or_else(|| "无（被信号终止）".to_owned(), |c| c.to_string())
}

fn has_extract_summary(output: &Output) -> bool {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|l| l.contains("个用例成功"))
}

fn side_from_exit(output: &Output, out: &Path, side: &str) -> Result<SideResult, ToolError> {
    match output.status.code() {
        Some(0) => read_dump(out, side).map(|d| SideResult::Dump(Box::new(d))),
        Some(1) => Ok(SideResult::Unavailable),
        code => Err(ToolError::new(
            format!("{side}命令异常退出（退出码 {}）", code_label(code)),
            output_text(output),
        )),
    }
}

fn read_dump(path: &Path, side: &str) -> Result<LayoutDump, ToolError> {
    let text = fs::read_to_string(path)
        .map_err(|e| ToolError::new(format!("{side}退出 0 但没有写出可读的转储"), e.to_string()))?;
    LayoutDump::from_json(&text).map_err(|e| ToolError::new(format!("{side}写出的转储不合法"), e))
}

fn single_json_in(dir: &Path) -> Result<PathBuf, ToolError> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries =
            fs::read_dir(&d).map_err(|e| ToolError::new("读不了参考端输出目录", e.to_string()))?;
        for entry in entries {
            let path = entry
                .map_err(|e| ToolError::new("读不了参考端输出目录", e.to_string()))?
                .path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|x| x == "json") {
                found.push(path);
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        n => Err(ToolError::new(
            format!("参考端输出目录里应恰有 1 份转储，实际 {n} 份"),
            "",
        )),
    }
}

fn absolute(p: &Path) -> Result<PathBuf, ToolError> {
    std::path::absolute(p).map_err(|e| ToolError::new("无法解析绝对路径", e.to_string()))
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn prepare_dir(dir: &Path) -> Result<(), ToolError> {
    fs::create_dir_all(dir).map_err(|e| ToolError::new("创建工作目录失败", e.to_string()))
}

fn reset_dir(dir: &Path) -> Result<(), ToolError> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| ToolError::new("清理工作目录失败", e.to_string()))?;
    }
    fs::create_dir_all(dir).map_err(|e| ToolError::new("创建工作目录失败", e.to_string()))
}

fn remove_file_if_exists(path: &Path) -> Result<(), ToolError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ToolError::new("清理旧转储失败", e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_template_quotes_values_once() {
        let q = quote_arg("a b/c.html");
        assert_eq!(
            fill_template("x {html} y", &[("html", "a b/c.html")]),
            format!("x {q} y")
        );
        assert_eq!(
            fill_template("x \"{html}\" y", &[("html", "a b/c.html")]),
            format!("x {q} y")
        );
        assert_eq!(
            fill_template("x '{html}' y", &[("html", "a b/c.html")]),
            format!("x {q} y")
        );
    }

    #[test]
    fn case_id_is_relative_to_case_root() {
        let root = Path::new("/r/dict");
        assert_eq!(
            case_id_for(Path::new("/r/dict/a/b.html"), root).unwrap(),
            "a/b.html"
        );
        assert!(case_id_for(Path::new("/r/other/b.html"), root).is_err());
    }
}
