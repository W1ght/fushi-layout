//! fuzz 的命令行编排：校验命令的退出码约定、候选文件放置、以及
//! 「生成 → 跑对照 → 失败自动缩减 → 按文字 × 特性归类收进 `corpus/fuzz/`」流水线（issue #7）。
//!
//! ## `fuzz reduce --cmd` 校验命令退出码约定
//!
//! | 退出码 | 含义 |
//! |---|---|
//! | 0 | 候选不复现（对照通过） |
//! | 1 | 候选仍复现对照失败 |
//! | 125 | 无法判定（例如参考端对该候选给不出可信答案），候选被丢弃（同 `git bisect` 的 skip） |
//! | 其他 / 被信号终止 / 启动失败 | 工具错误：缩减立即中止并报错 |
//!
//! `{file}` 占位符替换为候选文件的路径（自动加引号）。候选文件写在**原用例同一目录**里，
//! 所以用例里的相对资源路径（`../../../fonts/fonts.css` 等）对候选同样可解析。

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::fuzz::{self, ReduceReport, Verdict};
use crate::pair_run::{self, PairOutcome, PairRunner, Reference, ToolError};

/// `--cmd` 约定里「无法判定」的退出码。
pub const EXIT_UNRESOLVED: i32 = 125;

/// 与原用例同目录的候选文件；析构时删除。
pub struct CandidateFile {
    path: PathBuf,
}

impl CandidateFile {
    /// 在 `original` 所在目录建一个候选路径（`<名>.fl-reduce-<pid>.html`，已在 .gitignore 里忽略）。
    pub fn beside(original: &Path) -> Result<CandidateFile, String> {
        let original = std::path::absolute(original).map_err(|e| e.to_string())?;
        let dir = original
            .parent()
            .ok_or_else(|| format!("{} 没有上级目录", original.display()))?;
        let stem = original
            .file_stem()
            .map_or_else(|| "case".into(), |s| s.to_string_lossy().into_owned());
        let path = dir.join(format!("{stem}.fl-reduce-{}.html", std::process::id()));
        Ok(CandidateFile { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write(&self, html: &str) -> Result<(), String> {
        fs::write(&self.path, html).map_err(|e| format!("写不了候选 {}：{e}", self.path.display()))
    }
}

impl Drop for CandidateFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// 按 `--cmd` 退出码约定把一次运行映射为判定。
pub fn verdict_from_exit(code: Option<i32>, detail: &str) -> Result<Verdict, String> {
    match code {
        Some(0) => Ok(Verdict::NotReproduced),
        Some(1) => Ok(Verdict::Reproduced),
        Some(EXIT_UNRESOLVED) => Ok(Verdict::Unresolved),
        Some(c) => Err(format!(
            "校验命令退出码 {c} 不在约定内（0 不复现 / 1 复现 / 125 无法判定），按工具错误中止\n{detail}"
        )),
        None => Err(format!("校验命令被信号终止，按工具错误中止\n{detail}")),
    }
}

/// 用 `--cmd` 模板判定一个候选文件。
pub fn command_verdict(template: &str, file: &Path) -> Result<Verdict, String> {
    let file_str = file.to_string_lossy();
    let line = if template.contains("{file}") {
        pair_run::fill_template(template, &[("file", &file_str)])
    } else {
        format!("{template} {}", pair_run::quote_arg(&file_str))
    };
    let output = pair_run::run_shell(&line).map_err(|e| format!("校验命令启动失败：{e}"))?;
    verdict_from_exit(output.status.code(), &pair_run::output_text(&output))
}

/// 缩减磁盘上的一个用例：候选写在原用例同目录，交给 `judge` 判定。
pub fn reduce_file(
    original_path: &Path,
    mut judge: impl FnMut(&Path) -> Result<Verdict, String>,
) -> Result<ReduceReport, String> {
    let original = fs::read_to_string(original_path)
        .map_err(|e| format!("读不到 {}：{e}", original_path.display()))?;
    let candidate = CandidateFile::beside(original_path)?;
    fuzz::reduce_html(&original, |html| {
        candidate.write(html)?;
        judge(candidate.path())
    })
}

/// 对照失败的类别；缩减时候选必须保持同一类别才算「仍复现」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// 两端都有转储，L1 有不一致。
    Mismatch,
    /// 被测端报告无法排版（退出码 1）。
    EngineFailed,
}

/// 一次成对运行的归类结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairVerdict {
    Pass,
    Fail(FailureKind),
    ReferenceUnavailable,
}

/// 成对运行 `html`（case_root 取其所在目录），归为通过 / 失败类别 / 参考端不可用。
pub fn judge_pair(runner: &PairRunner, html: &Path) -> Result<PairVerdict, ToolError> {
    let abs = std::path::absolute(html).map_err(|e| ToolError {
        summary: "无法解析绝对路径".to_owned(),
        detail: e.to_string(),
    })?;
    let root = abs.parent().unwrap_or(Path::new("/")).to_path_buf();
    Ok(match runner.run(&abs, &root)? {
        PairOutcome::ReferenceUnavailable => PairVerdict::ReferenceUnavailable,
        PairOutcome::EngineFailed => PairVerdict::Fail(FailureKind::EngineFailed),
        PairOutcome::Compared(m) if m.is_empty() => PairVerdict::Pass,
        PairOutcome::Compared(_) => PairVerdict::Fail(FailureKind::Mismatch),
    })
}

/// 把成对运行结果映射为缩减判定：只有同一失败类别才算复现。
pub fn pair_to_verdict(v: PairVerdict, kind: FailureKind) -> Verdict {
    match v {
        PairVerdict::Fail(k) if k == kind => Verdict::Reproduced,
        PairVerdict::Fail(_) | PairVerdict::Pass => Verdict::NotReproduced,
        PairVerdict::ReferenceUnavailable => Verdict::Unresolved,
    }
}

/// 流水线配置。
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    /// 工作目录：生成的用例放 `<work>/cases/<文字>/`，中间转储放 `<work>/dumps/`。
    pub work_dir: PathBuf,
    /// conformance 目录（含 `fonts/fonts.css`、`reference/extract.mjs`、`corpus/`）。
    pub conformance_dir: PathBuf,
    pub scripts: Vec<String>,
    pub count: usize,
    pub seed: u64,
    pub reference: Reference,
    pub engine_cmd: String,
    pub tolerance: f64,
    /// 失败缩减后是否收进 `<conformance>/corpus/fuzz/`。
    pub archive: bool,
}

/// 一个失败用例的处理结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PipelineFailure {
    pub case: String,
    pub kind: FailureKind,
    pub original_bytes: usize,
    pub minimized_bytes: usize,
    pub oracle_calls: usize,
    pub script: String,
    pub features: Vec<String>,
    pub minimized: String,
    pub archived: Option<String>,
}

/// 流水线汇总。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PipelineReport {
    pub generated: usize,
    pub passed: usize,
    /// 生成的用例参考端给不出可信答案（生成器缺陷，如落到系统字体），需要修生成器。
    pub reference_unavailable: Vec<String>,
    pub failures: Vec<PipelineFailure>,
}

impl PipelineReport {
    /// 全部生成用例都通过且参考端全部可用。
    pub fn all_passed(&self) -> bool {
        self.failures.is_empty() && self.reference_unavailable.is_empty()
    }
}

/// 生成 → 跑对照 → 失败自动缩减 → 归类归档。工具错误立即返回 `Err`。
pub fn run_pipeline(cfg: &PipelineConfig) -> Result<PipelineReport, String> {
    let work = std::path::absolute(&cfg.work_dir).map_err(|e| e.to_string())?;
    let conformance = std::path::absolute(&cfg.conformance_dir).map_err(|e| e.to_string())?;
    let fonts_css = conformance.join("fonts").join("fonts.css");
    if !fonts_css.is_file() {
        return Err(format!("找不到锁定字体表 {}", fonts_css.display()));
    }
    let runner = PairRunner {
        reference: cfg.reference.clone(),
        engine_cmd: cfg.engine_cmd.clone(),
        tolerance: cfg.tolerance,
        work_dir: work.join("dumps"),
    };
    let tool = |e: ToolError| format!("工具错误，流水线中止：{}", e.full());

    let mut report = PipelineReport::default();
    for script in &cfg.scripts {
        let dir = work.join("cases").join(script);
        fs::create_dir_all(&dir).map_err(|e| format!("创建目录 {} 失败：{e}", dir.display()))?;
        let href = fuzz::relative_path(&dir, &fonts_css).ok_or_else(|| {
            "工作目录与 conformance 目录不在同一个盘上，无法引用锁定字体".to_owned()
        })?;
        for offset in 0..cfg.count {
            let seed = cfg.seed.wrapping_add(offset as u64);
            let case = fuzz::generate_case(script, seed, &href)?;
            let path = dir.join(format!("fuzz-{seed}.html"));
            fs::write(&path, &case.html).map_err(|e| format!("写不了 {}：{e}", path.display()))?;
            report.generated += 1;
            let shown = path.to_string_lossy().into_owned();

            let kind = match judge_pair(&runner, &path).map_err(tool)? {
                PairVerdict::Pass => {
                    report.passed += 1;
                    continue;
                }
                PairVerdict::ReferenceUnavailable => {
                    report.reference_unavailable.push(shown);
                    continue;
                }
                PairVerdict::Fail(kind) => kind,
            };

            let mut tool_error: Option<ToolError> = None;
            let reduced = reduce_file(&path, |candidate| match judge_pair(&runner, candidate) {
                Ok(v) => Ok(pair_to_verdict(v, kind)),
                Err(e) => {
                    let msg = e.full();
                    tool_error = Some(e);
                    Err(msg)
                }
            });
            if let Some(e) = tool_error {
                return Err(tool(e));
            }
            let reduced = reduced?;
            let archived = if cfg.archive {
                let corpus = conformance.join("corpus");
                Some(
                    fuzz::archive_reduced(&reduced.minimized_html, &dir, &corpus)?
                        .to_string_lossy()
                        .into_owned(),
                )
            } else {
                None
            };
            let minimized = dir.join(format!("fuzz-{seed}.min.html"));
            fs::write(&minimized, &reduced.minimized_html)
                .map_err(|e| format!("写不了 {}：{e}", minimized.display()))?;
            report.failures.push(PipelineFailure {
                case: shown,
                kind,
                original_bytes: reduced.original_bytes,
                minimized_bytes: reduced.minimized_bytes,
                oracle_calls: reduced.oracle_calls,
                script: reduced.inferred_script,
                features: reduced.inferred_features,
                minimized: minimized.to_string_lossy().into_owned(),
                archived,
            });
        }
    }
    Ok(report)
}
