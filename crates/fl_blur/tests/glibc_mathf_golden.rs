//! `glibc_mathf` 与参考端 glibc 2.43 逐位比对。
//!
//! 向量由 `tests/data/glibc_mathf/gen.c` 在 WSL 发行版 fl-local-ref（Ubuntu 26.04，glibc 2.43，
//! x86-64 带 FMA，与参考端相同）上生成，生成命令见该文件开头。每行是输入与结果的位模式。
//!
//! 结果为 NaN 的样本只核对「是 NaN」：glibc 的 `__math_invalidf` 等返回的 NaN 符号与载荷随指令集
//! 而变，`glibc_mathf` 统一返回规范 NaN（见各函数注释），下游只按 NaN 处理。其余样本按位相等。
use fl_blur::glibc_mathf;

/// 解析一行十六进制位模式。
fn fields(line: &str) -> Vec<u32> {
    line.split_ascii_whitespace()
        .map(|w| u32::from_str_radix(w, 16).expect("十六进制位模式"))
        .collect()
}

/// 逐行求值并比对，返回样本数；不一致时列出前若干个后失败。
fn check(name: &str, data: &str, eval: &dyn Fn(&[u32]) -> f32) -> usize {
    let mut count = 0;
    let mut bad = Vec::new();
    for line in data.lines().filter(|l| !l.trim().is_empty()) {
        let v = fields(line);
        let (args, want) = v.split_at(v.len() - 1);
        let want = f32::from_bits(want[0]);
        let got = eval(args);
        let same = if want.is_nan() {
            got.is_nan()
        } else {
            got.to_bits() == want.to_bits()
        };
        if !same {
            bad.push(format!("{line} → {:08x}", got.to_bits()));
        }
        count += 1;
    }
    assert!(
        bad.is_empty(),
        "{name}：{} / {count} 个样本与 glibc 2.43 不一致，例如：\n{}",
        bad.len(),
        bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
    );
    count
}

fn unary(name: &str, data: &str, f: fn(f32) -> f32) {
    let n = check(name, data, &|a| f(f32::from_bits(a[0])));
    assert!(n > 3000, "{name} 样本太少：{n}");
}

fn binary(name: &str, data: &str, f: fn(f32, f32) -> f32) {
    let n = check(name, data, &|a| {
        f(f32::from_bits(a[0]), f32::from_bits(a[1]))
    });
    assert!(n > 4000, "{name} 样本太少：{n}");
}

#[test]
fn powf_matches_glibc_bitwise() {
    binary(
        "powf",
        include_str!("data/glibc_mathf/powf.txt"),
        glibc_mathf::powf,
    );
}

#[test]
fn sinf_matches_glibc_bitwise() {
    unary(
        "sinf",
        include_str!("data/glibc_mathf/sinf.txt"),
        glibc_mathf::sinf,
    );
}

#[test]
fn cosf_matches_glibc_bitwise() {
    unary(
        "cosf",
        include_str!("data/glibc_mathf/cosf.txt"),
        glibc_mathf::cosf,
    );
}

#[test]
fn expf_matches_glibc_bitwise() {
    unary(
        "expf",
        include_str!("data/glibc_mathf/expf.txt"),
        glibc_mathf::expf,
    );
}

#[test]
fn log2f_matches_glibc_bitwise() {
    unary(
        "log2f",
        include_str!("data/glibc_mathf/log2f.txt"),
        glibc_mathf::log2f,
    );
}

#[test]
#[cfg(feature = "correctly-rounded")]
fn acosf_matches_glibc_bitwise() {
    unary(
        "acosf",
        include_str!("data/glibc_mathf/acosf.txt"),
        glibc_mathf::acosf,
    );
}

#[test]
#[cfg(feature = "correctly-rounded")]
fn cbrtf_matches_glibc_bitwise() {
    unary(
        "cbrtf",
        include_str!("data/glibc_mathf/cbrtf.txt"),
        glibc_mathf::cbrtf,
    );
}

#[test]
#[cfg(feature = "correctly-rounded")]
fn atan2f_matches_glibc_bitwise() {
    binary(
        "atan2f",
        include_str!("data/glibc_mathf/atan2f.txt"),
        glibc_mathf::atan2f,
    );
}
