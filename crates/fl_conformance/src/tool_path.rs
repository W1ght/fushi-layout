//! 外部命令解析：与 `conformance/reference/proc.mjs` 同一规则，先解析出绝对路径再交给 [`Command`]，
//! 不让进程启动按命令名自己查找（Windows 会先查当前目录，POSIX 会把 PATH 的空项 / 相对项当作当前目录）。
//!
//! 解析顺序（找到即停）：
//! 1. 绝对路径：只校验存在性；
//! 2. 覆盖变量 `FL_<名字大写>`（如 `FL_NODE`）：设置了就必须是存在的绝对路径，否则直接报错；
//! 3. PATH 中的绝对目录：node 等工具的安装位置因平台和版本管理器而异，PATH 是唯一通用的声明途径，
//!    这里只接受绝对目录，空项与相对项跳过。Windows 只认 `.exe` / `.com`（[`Command`] 直接启动的形式）。
//!
//! 命令模板要经平台 shell 解释（见 [`crate::pair_run`]），shell 本身也按固定位置解析，见 [`shell`]。
//!
//! [`Command`]: std::process::Command

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// 按上面的规则解析 `name`（裸命令名或绝对路径），读取当前进程环境。
pub fn resolve_executable(name: &str) -> Result<PathBuf, String> {
    resolve_with(name, &|key| std::env::var_os(key), cfg!(windows))
}

/// 可注入环境与平台的解析实现（供测试覆盖 Windows / POSIX 两套规则）。
pub fn resolve_with(
    name: &str,
    env: &dyn Fn(&str) -> Option<OsString>,
    windows: bool,
) -> Result<PathBuf, String> {
    let path = Path::new(name);
    if path.is_absolute() {
        return if path.is_file() {
            Ok(path.to_path_buf())
        } else {
            Err(format!("找不到可执行文件：{name}"))
        };
    }
    let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if !valid {
        return Err(format!("命令名不合法（只接受裸命令名或绝对路径）：{name}"));
    }
    let key = format!("FL_{}", name.to_ascii_uppercase().replace(['.', '-'], "_"));
    if let Some(v) = env(&key).filter(|v| !v.is_empty()) {
        let p = PathBuf::from(v);
        if !p.is_absolute() {
            return Err(format!("{key} 必须是绝对路径"));
        }
        if !p.is_file() {
            return Err(format!("{key} 指向的文件不存在：{}", p.display()));
        }
        return Ok(p);
    }
    let path_var = env("PATH").unwrap_or_default();
    let names: Vec<String> = if windows {
        vec![format!("{name}.exe"), format!("{name}.com")]
    } else {
        vec![name.to_owned()]
    };
    for dir in split_path(&path_var, windows) {
        if !dir.is_absolute() {
            continue;
        }
        for file in &names {
            let p = dir.join(file);
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    Err(format!(
        "找不到 {name}：请把 {key} 设为其绝对路径，或把所在目录以绝对路径加入 PATH"
    ))
}

/// 按平台分隔符拆 PATH（测试会在一个平台上模拟另一个平台，所以不用 `std::env::split_paths`）。
fn split_path(path_var: &OsString, windows: bool) -> Vec<PathBuf> {
    let sep = if windows { ';' } else { ':' };
    path_var
        .to_string_lossy()
        .split(sep)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// 执行命令模板用的平台 shell 的绝对路径。
///
/// Windows 取 `%ComSpec%`（必须是存在的绝对路径），缺省为 `%SystemRoot%\System32\cmd.exe`；
/// 其他平台取 POSIX 规定的 `/bin/sh`。
pub fn shell() -> Result<PathBuf, String> {
    if cfg!(windows) {
        if let Some(v) = std::env::var_os("ComSpec").filter(|v| !v.is_empty()) {
            return resolve_executable(&v.to_string_lossy())
                .map_err(|e| format!("ComSpec 必须是存在的绝对路径：{e}"));
        }
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
        resolve_executable(
            &PathBuf::from(root)
                .join("System32")
                .join("cmd.exe")
                .to_string_lossy(),
        )
    } else {
        resolve_executable("/bin/sh")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fl-tool-path-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn override_must_be_existing_absolute_path() {
        let dir = scratch("override");
        let pinned = dir.join("node-pinned");
        fs::write(&pinned, "").unwrap();
        let env = |k: &str| match k {
            "FL_NODE" => Some(pinned.clone().into_os_string()),
            _ => None,
        };
        assert_eq!(resolve_with("node", &env, false).unwrap(), pinned);
        let rel = |k: &str| (k == "FL_NODE").then(|| OsString::from("node"));
        assert!(resolve_with("node", &rel, false)
            .unwrap_err()
            .contains("绝对路径"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn path_lookup_skips_relative_entries_and_needs_exe_on_windows() {
        let dir = scratch("path");
        fs::write(dir.join("fl-tool"), "").unwrap();
        let sep = if cfg!(windows) { ";" } else { ":" };
        let rel = dir.strip_prefix(std::env::current_dir().unwrap()).ok();
        // 相对项（哪怕指向真实存在的目录）与空项都不查。
        let mut entries = vec![String::new(), ".".to_owned()];
        if let Some(rel) = rel {
            entries.push(rel.to_string_lossy().into_owned());
        }
        let only_rel = OsString::from(entries.join(sep));
        let env = |k: &str| (k == "PATH").then(|| only_rel.clone());
        assert!(resolve_with("fl-tool", &env, cfg!(windows)).is_err());
        // Windows 规则下，无扩展名文件不算可执行文件，补上 .exe 后才找到。
        let abs = OsString::from(dir.to_string_lossy().into_owned());
        let env_abs = |k: &str| (k == "PATH").then(|| abs.clone());
        if cfg!(windows) {
            assert!(resolve_with("fl-tool", &env_abs, true).is_err());
            fs::write(dir.join("fl-tool.exe"), "").unwrap();
            assert_eq!(
                resolve_with("fl-tool", &env_abs, true).unwrap(),
                dir.join("fl-tool.exe")
            );
        } else {
            assert_eq!(
                resolve_with("fl-tool", &env_abs, false).unwrap(),
                dir.join("fl-tool")
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_relative_paths_as_names() {
        let none = |_: &str| None;
        assert!(resolve_with("../bin/node", &none, false)
            .unwrap_err()
            .contains("命令名不合法"));
        assert!(shell().unwrap().is_absolute());
    }
}
