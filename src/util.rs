//! 通用小工具：哈希、时间、随机 ID、临时目录。

use md5::{Digest, Md5};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 与 Python `hashlib.md5(x).hexdigest()` 一致。
pub fn md5_hex(bytes: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 截取前 n 位十六进制的 md5，对应 `hexdigest()[:n]`。
pub fn md5_prefix(bytes: &[u8], n: usize) -> String {
    md5_hex(bytes).chars().take(n).collect()
}

/// 当前 Unix 秒（浮点），对应 Python `time.time()`。
pub fn now_ts() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or_default()
}

/// 生成合集 id：`uuid4().hex[:12]`。
pub fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// 密码学随机的小写十六进制，用来做浏览器空间和管理口令。
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut buf);
    buf.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 临时文件放这里。`/tmp` 只剩十几兆时，改到项目下的 `data/tmp`。
///
/// 只在首次调用时探测一次磁盘，避免每次调用都启动 `df`。
/// 子进程通过 `TMPDIR` 环境变量显式指定目录，不修改进程级环境变量，
/// 免得与其它线程读写环境变量产生竞争。
pub fn scratch_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(pick_scratch_dir).clone()
}

fn pick_scratch_dir() -> PathBuf {
    let fallback = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("data/tmp");
    let _ = std::fs::create_dir_all(&fallback);
    let system = std::env::temp_dir();
    // 一集音频加转写中间文件，十几兆的 /tmp 一定不够。
    const NEED: u64 = 1024 * 1024 * 1024;
    let system_usable = match available_bytes(&system) {
        Some(free) => free >= NEED,
        // 拿不到剩余空间（例如 macOS 的 df 没有 --output）时退回可写探测。
        None => is_writable(&system),
    };
    if system_usable {
        system
    } else {
        fallback
    }
}

/// 在有空间的磁盘上建临时目录。
pub fn work_tempdir() -> std::io::Result<tempfile::TempDir> {
    let dir = scratch_dir();
    std::fs::create_dir_all(&dir)?;
    tempfile::TempDir::new_in(dir)
}

fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".v2t-probe-{}", std::process::id()));
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn available_bytes(path: &Path) -> Option<u64> {
    let path = path.to_str()?;
    let output = std::process::Command::new("df")
        .args(["-B1", "--output=avail", path])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().nth(1)?.trim().parse().ok()
}

/// 判断可执行文件是否存在且可执行。
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && path
            .metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

/// 在 PATH 中查找可执行文件并返回完整路径（不启动子进程）。
pub fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    if name.contains('/') {
        let path = std::path::Path::new(name);
        return is_executable(path).then(|| path.to_path_buf());
    }
    std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .map(|dir| std::path::Path::new(dir).join(name))
        .find(|path| is_executable(path))
}

/// 判断可执行文件是否在 PATH 中（不启动进程）。
pub fn tool_exists(name: &str) -> bool {
    find_in_path(name).is_some()
}

/// 句柄被丢弃时中止后台任务：客户端断开后不留下没人收的下载/转写。
pub struct AbortOnDrop<T>(pub tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 临时文件的守卫：没换到正式名字之前被取消或出错，就把半成品删掉。
/// 大文件下载中断后不会在 static/downloads 里留下没人认领的碎片。
pub struct TempFileGuard {
    path: std::path::PathBuf,
    armed: bool,
}

impl TempFileGuard {
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self {
            path: path.into(),
            armed: true,
        }
    }

    /// 文件已经换到正式位置，别删。
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
