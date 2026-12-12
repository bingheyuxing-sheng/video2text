//! 通用小工具：哈希、时间、随机 ID。

use md5::{Digest, Md5};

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

/// 判断可执行文件是否存在且可执行。
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && path
            .metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

/// 判断可执行文件是否在 PATH 中（不启动进程）。
pub fn tool_exists(name: &str) -> bool {
    if name.contains('/') {
        return is_executable(std::path::Path::new(name));
    }
    std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .any(|dir| is_executable(&std::path::Path::new(dir).join(name)))
}
