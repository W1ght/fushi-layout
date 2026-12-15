//! 本地资源的统一读取：子框架文档（`<iframe src>`）、作者样式表（`<link rel=stylesheet>`）、`@import`
//! 与 `@font-face` 的本地字体都经 [`ResourceRoot`] 解析与读取。
//!
//! 约束（任何一条不满足都按「资源加载失败」处理，与远程地址被离线规则拒绝同一结果）：
//! - 路径先按 [`crate::style::resolve_local_path`] 解析（去掉 `?query` / `#fragment`、解码 `%HH`、
//!   `file:///` URL）；
//! - 只接受普通本地路径：拒绝 UNC（`\\host\share`、`\\?\UNC\…`）、设备命名空间（`\\.\…`）与非盘符的
//!   逐字前缀。这一步在任何文件系统访问之前做——在 Windows 上访问 UNC 路径本身就会发起 SMB 连接、
//!   把当前用户的 NTLM 凭据发给对方；
//! - 规范化（消去 `.` / `..`、解开符号链接）后必须位于资源根之下：绝对路径、`file:///` 与 `../`
//!   都逃不出资源根；
//! - 必须是普通文件（拒绝目录、设备文件如 `/dev/zero`、命名管道）；
//! - 读取字节数有上限（用 `take` 读，超限即失败，不会先把整个文件读进内存）。
//!
//! 资源根的定义见 [`crate::RenderOptions::resource_root`]：缺省为顶层文档的基准目录，同一次渲染里的
//! 子框架文档共用顶层的资源根。

use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf, Prefix};

/// 单个子框架文档或样式表的字节上限。
pub const MAX_DOCUMENT_BYTES: u64 = 16 * 1024 * 1024;

/// 单个本地字体文件的字节上限（CJK 字体集合可达上百 MB）。
pub const MAX_FONT_BYTES: u64 = 256 * 1024 * 1024;

/// 一次渲染的资源根（已规范化）。根目录本身不可用（不存在、不是普通本地路径）时拒绝一切本地资源。
#[derive(Debug, Clone)]
pub struct ResourceRoot {
    canonical: Option<PathBuf>,
}

impl ResourceRoot {
    /// 以目录 `root` 为资源根。
    pub fn new(root: &Path) -> Self {
        let canonical = is_plain_local(root)
            .then(|| root.canonicalize().ok())
            .flatten()
            .filter(|c| c.is_dir());
        Self { canonical }
    }

    /// 把 `href`（相对 `base_dir` 的路径或 `file:///` URL）解析为资源根之下、不超过 `max_bytes` 的
    /// 普通文件的规范路径。调用方先排除 `data:` 与远程地址。
    pub fn resolve(&self, base_dir: &Path, href: &str, max_bytes: u64) -> Option<PathBuf> {
        self.check(&crate::style::resolve_local_path(base_dir, href), max_bytes)
    }

    /// 检查已解析的本地路径 `path`：返回其规范路径（见模块文档的约束）。
    pub fn check(&self, path: &Path, max_bytes: u64) -> Option<PathBuf> {
        let root = self.canonical.as_ref()?;
        if !is_plain_local(path) {
            return None;
        }
        let canonical = path.canonicalize().ok()?;
        if !canonical.starts_with(root) {
            return None;
        }
        let meta = canonical.metadata().ok()?;
        (meta.is_file() && meta.len() <= max_bytes).then_some(canonical)
    }

    /// 读取已解析的本地路径 `path`（约束同 [`Self::check`]），返回字节与规范路径。
    pub fn read(&self, path: &Path, max_bytes: u64) -> Option<(Vec<u8>, PathBuf)> {
        let canonical = self.check(path, max_bytes)?;
        let mut bytes = Vec::new();
        File::open(&canonical)
            .ok()?
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() as u64 <= max_bytes).then_some((bytes, canonical))
    }
}

/// 普通本地路径：没有前缀，或前缀是盘符（`D:`、`\\?\D:`）。UNC、设备命名空间与其它逐字前缀都不是。
fn is_plain_local(path: &Path) -> bool {
    path.components().all(|c| match c {
        Component::Prefix(p) => matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
        _ => true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fl_local_resource_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root/sub")).unwrap();
        std::fs::write(dir.join("root/a.css"), "a{}").unwrap();
        std::fs::write(dir.join("root/sub/b.css"), "b{}").unwrap();
        std::fs::write(dir.join("outside.css"), "x{}").unwrap();
        dir
    }

    #[test]
    fn resources_stay_under_the_root() {
        let dir = scratch("root");
        let root = ResourceRoot::new(&dir.join("root"));
        let sub = dir.join("root/sub");
        assert!(root.resolve(&sub, "b.css", 100).is_some());
        assert!(root.resolve(&sub, "../a.css?x=1#y", 100).is_some());
        // `..` 逃出资源根、绝对路径、file:/// URL 都拒绝。
        assert!(root.resolve(&sub, "../../outside.css", 100).is_none());
        let outside = dir.join("outside.css");
        assert!(root.resolve(&sub, outside.to_str().unwrap(), 100).is_none());
        let url = format!(
            "file:///{}",
            outside.to_str().unwrap().trim_start_matches('/')
        );
        assert!(root.resolve(&sub, &url, 100).is_none());
        // 目录不是普通文件；超过字节上限的拒绝。
        assert!(root.resolve(&dir.join("root"), "sub", 100).is_none());
        assert!(root.resolve(&sub, "b.css", 2).is_none());
        let (bytes, _) = root.read(&sub.join("b.css"), 3).unwrap();
        assert_eq!(bytes, b"b{}");
        assert!(root.read(&sub.join("b.css"), 2).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// UNC 与设备路径在访问文件系统之前就被拒绝（访问 UNC 会泄露 NTLM 凭据）。
    #[test]
    fn unc_and_device_paths_are_rejected_before_any_access() {
        assert!(is_plain_local(Path::new("a/b.css")));
        assert!(is_plain_local(Path::new("/abs/b.css")));
        #[cfg(windows)]
        {
            assert!(is_plain_local(Path::new(r"D:\x\b.css")));
            assert!(is_plain_local(Path::new(r"\\?\D:\x\b.css")));
            assert!(!is_plain_local(Path::new(r"\\host\share\b.css")));
            assert!(!is_plain_local(Path::new("//host/share/b.css")));
            assert!(!is_plain_local(Path::new(r"\\?\UNC\host\share\b.css")));
            assert!(!is_plain_local(Path::new(r"\\.\NUL")));
            // 相对基准目录拼上以 `//` 开头的地址会整个替换成 UNC 路径。
            let joined =
                crate::style::resolve_local_path(Path::new(r"D:\docs"), "//host/share/x.css");
            assert!(!is_plain_local(&joined));
        }
    }

    #[cfg(unix)]
    #[test]
    fn device_files_are_not_regular_files() {
        let root = ResourceRoot::new(Path::new("/"));
        assert!(root.check(Path::new("/dev/zero"), u64::MAX).is_none());
    }
}
