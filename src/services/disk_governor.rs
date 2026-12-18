//! 磁盘治理：按 TTL 与总量上限回收 downloads 与 Chrome profile，超限时最旧优先淘汰。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sqlx::SqlitePool;

use crate::config::Settings;
use crate::integrations::douyin_cdp;
use crate::services::downloader::ROOT as DOWNLOADS_ROOT;

/// 测试可注入的 mtime 覆盖函数：返回 `Some` 时替换真实文件修改时间。
type MtimeOverride<'a> = &'a dyn Fn(&Path) -> Option<SystemTime>;

/// 单个目录的回收策略。`None` 表示不限制对应维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub ttl: Option<Duration>,
    pub max_bytes: Option<u64>,
}

impl Policy {
    /// 由 `小时`、`MB` 配置换算；0 表示禁用该项限制。
    pub fn from_hours_mb(ttl_hours: u64, max_mb: u64) -> Self {
        Self {
            ttl: (ttl_hours > 0).then(|| Duration::from_secs(ttl_hours.saturating_mul(3600))),
            max_bytes: (max_mb > 0).then(|| max_mb.saturating_mul(1024 * 1024)),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    pub removed: usize,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct GovernanceReport {
    pub downloads: CleanupReport,
    pub profile: CleanupReport,
}

struct EntryStats {
    path: PathBuf,
    name: String,
    size: u64,
    modified: SystemTime,
    is_dir: bool,
}

struct TreeStats {
    size: u64,
    latest: Option<SystemTime>,
    has_file: bool,
}

fn max_time(a: Option<SystemTime>, b: Option<SystemTime>) -> Option<SystemTime> {
    match (a, b) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (Some(time), None) | (None, Some(time)) => Some(time),
        (None, None) => None,
    }
}

fn modified_of(path: &Path, meta: &fs::Metadata, mtime: MtimeOverride<'_>) -> Option<SystemTime> {
    mtime(path).or_else(|| meta.modified().ok())
}

fn tree_stats(dir: &Path, mtime: MtimeOverride<'_>) -> TreeStats {
    let mut stats = TreeStats {
        size: 0,
        latest: None,
        has_file: false,
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return stats;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            let sub = tree_stats(&path, mtime);
            stats.size = stats.size.saturating_add(sub.size);
            stats.has_file |= sub.has_file;
            stats.latest = max_time(stats.latest, sub.latest);
        } else {
            stats.has_file = true;
            stats.size = stats.size.saturating_add(meta.len());
            stats.latest = max_time(stats.latest, modified_of(&path, &meta, mtime));
        }
    }
    if !stats.has_file {
        stats.latest = max_time(
            stats.latest,
            fs::symlink_metadata(dir)
                .ok()
                .and_then(|meta| modified_of(dir, &meta, mtime)),
        );
    }
    stats
}

fn entry_stats(path: &Path, mtime: MtimeOverride<'_>) -> Option<EntryStats> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let meta = fs::symlink_metadata(path).ok()?;
    let (size, modified) = if meta.is_dir() {
        let tree = tree_stats(path, mtime);
        (
            tree.size,
            tree.latest
                .or_else(|| modified_of(path, &meta, mtime))
                .unwrap_or(UNIX_EPOCH),
        )
    } else {
        (
            meta.len(),
            modified_of(path, &meta, mtime).unwrap_or(UNIX_EPOCH),
        )
    };
    Some(EntryStats {
        path: path.to_path_buf(),
        name,
        size,
        modified,
        is_dir: meta.is_dir(),
    })
}

fn delete_entry(entry: &EntryStats) -> bool {
    let result = if entry.is_dir {
        fs::remove_dir_all(&entry.path)
    } else {
        fs::remove_file(&entry.path)
    };
    match result {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(path = %entry.path.display(), %err, "磁盘回收删除失败");
            false
        }
    }
}

/// 统计目录当前占用的字节数（含子目录，符号链接不跟进）。
pub fn directory_bytes(root: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| entry_stats(&entry.path(), &|_| None))
        .map(|entry| entry.size)
        .sum()
}

/// 回收一个目录下的顶层条目：先删超过 TTL 的，再按最旧优先淘汰到总量上限以内。
pub fn reclaim_entries(root: &Path, policy: &Policy, now: SystemTime) -> CleanupReport {
    reclaim_entries_with(root, policy, now, &|_| None)
}

fn reclaim_entries_with(
    root: &Path,
    policy: &Policy,
    now: SystemTime,
    mtime: MtimeOverride<'_>,
) -> CleanupReport {
    let mut report = CleanupReport::default();
    let Ok(entries) = fs::read_dir(root) else {
        return report;
    };
    let mut entries: Vec<EntryStats> = entries
        .flatten()
        .filter_map(|entry| entry_stats(&entry.path(), mtime))
        .collect();
    report.remaining_bytes = entries.iter().map(|entry| entry.size).sum();

    let cutoff = policy.ttl.and_then(|ttl| now.checked_sub(ttl));
    let mut kept = Vec::with_capacity(entries.len());
    for entry in entries.drain(..) {
        if cutoff.is_some_and(|cutoff| entry.modified < cutoff) && delete_entry(&entry) {
            report.removed += 1;
            report.freed_bytes = report.freed_bytes.saturating_add(entry.size);
            report.remaining_bytes = report.remaining_bytes.saturating_sub(entry.size);
            continue;
        }
        kept.push(entry);
    }

    if let Some(max_bytes) = policy.max_bytes {
        if report.remaining_bytes > max_bytes {
            kept.sort_by(|left, right| {
                left.modified
                    .cmp(&right.modified)
                    .then_with(|| left.name.cmp(&right.name))
            });
            for entry in kept.drain(..) {
                if report.remaining_bytes <= max_bytes {
                    break;
                }
                if delete_entry(&entry) {
                    report.removed += 1;
                    report.freed_bytes = report.freed_bytes.saturating_add(entry.size);
                    report.remaining_bytes = report.remaining_bytes.saturating_sub(entry.size);
                }
            }
        }
    }
    report
}

struct ProfileFile {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    cache: bool,
}

struct ProfileScan {
    files: Vec<ProfileFile>,
    total: u64,
    latest: Option<SystemTime>,
}

fn is_cache_component(name: &str) -> bool {
    if name.to_ascii_lowercase().contains("cache") {
        return true;
    }
    matches!(
        name,
        "Service Worker"
            | "Safe Browsing"
            | "CertificateRevocation"
            | "Dictionaries"
            | "segmentation_platform"
            | "Shared Dictionary"
    ) || name.starts_with("BrowserMetrics")
}

fn walk_profile(dir: &Path, in_cache: bool, scan: &mut ProfileScan, mtime: MtimeOverride<'_>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_cache = in_cache || is_cache_component(&name);
            walk_profile(&path, child_cache, scan, mtime);
        } else {
            let size = meta.len();
            let modified = modified_of(&path, &meta, mtime).unwrap_or(UNIX_EPOCH);
            scan.total = scan.total.saturating_add(size);
            scan.latest = max_time(scan.latest, Some(modified));
            scan.files.push(ProfileFile {
                path,
                size,
                modified,
                cache: in_cache,
            });
        }
    }
}

fn scan_profile(root: &Path, mtime: MtimeOverride<'_>) -> ProfileScan {
    let mut scan = ProfileScan {
        files: Vec::new(),
        total: 0,
        latest: None,
    };
    walk_profile(root, false, &mut scan, mtime);
    if scan.latest.is_none() {
        scan.latest = fs::symlink_metadata(root)
            .ok()
            .and_then(|meta| modified_of(root, &meta, mtime));
    }
    scan
}

fn remove_profile_file(path: &Path) -> bool {
    match fs::remove_file(path) {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "删除 Chrome profile 缓存文件失败");
            false
        }
    }
}

/// 检查 profile 是否被仍在运行的 Chrome 占用（Linux 下看 SingletonLock 里的 pid）。
fn profile_in_use(root: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(target) = fs::read_link(root.join("SingletonLock")) else {
            return false;
        };
        let text = target.to_string_lossy().into_owned();
        let Some(pid) = text
            .rsplit('-')
            .next()
            .and_then(|value| value.parse::<u32>().ok())
        else {
            return false;
        };
        let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) else {
            return false;
        };
        let needle = root.to_string_lossy();
        let needle = needle.as_bytes();
        let args: Vec<&[u8]> = cmdline
            .split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .collect();
        if !needle.is_empty()
            && args
                .iter()
                .any(|arg| *arg == needle || arg.windows(needle.len()).any(|part| part == needle))
        {
            return true;
        }
        args.first().is_some_and(|exe| {
            let exe = String::from_utf8_lossy(exe).to_ascii_lowercase();
            exe.contains("chrome") || exe.contains("chromium")
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root;
        false
    }
}

/// 回收 Chrome profile：长期未使用则整体删除；活跃时只清理过期缓存文件；
/// 超出总量上限时优先淘汰最旧的缓存文件并保留 Cookie/登录数据，仍超限才整体回收。
pub fn reclaim_profile(root: &Path, policy: &Policy, now: SystemTime) -> CleanupReport {
    reclaim_profile_with(root, policy, now, &|_| None)
}

fn reclaim_profile_with(
    root: &Path,
    policy: &Policy,
    now: SystemTime,
    mtime: MtimeOverride<'_>,
) -> CleanupReport {
    let mut report = CleanupReport::default();
    if !root.is_dir() {
        return report;
    }
    let cutoff = policy.ttl.and_then(|ttl| now.checked_sub(ttl));
    let scan = scan_profile(root, mtime);
    report.remaining_bytes = scan.total;

    if let Some(cutoff) = cutoff {
        if scan.latest.is_some_and(|latest| latest < cutoff) {
            if profile_in_use(root) {
                tracing::warn!(
                    path = %root.display(),
                    "Chrome profile 已过期但浏览器仍在运行，跳过整体删除"
                );
            } else {
                match fs::remove_dir_all(root) {
                    Ok(()) => {
                        report.removed = scan.files.len();
                        report.freed_bytes = report.remaining_bytes;
                        report.remaining_bytes = 0;
                        return report;
                    }
                    Err(err) => {
                        tracing::warn!(
                            path = %root.display(),
                            %err,
                            "删除过期的 Chrome profile 失败"
                        );
                    }
                }
            }
        }
    }

    let mut remaining_files = Vec::with_capacity(scan.files.len());
    for file in scan.files {
        if cutoff.is_some_and(|cutoff| file.cache && file.modified < cutoff)
            && remove_profile_file(&file.path)
        {
            report.removed += 1;
            report.freed_bytes = report.freed_bytes.saturating_add(file.size);
            report.remaining_bytes = report.remaining_bytes.saturating_sub(file.size);
            continue;
        }
        remaining_files.push(file);
    }

    if let Some(max_bytes) = policy.max_bytes {
        if report.remaining_bytes > max_bytes {
            let mut cache_order: Vec<usize> = remaining_files
                .iter()
                .enumerate()
                .filter(|(_, file)| file.cache)
                .map(|(index, _)| index)
                .collect();
            cache_order.sort_by(|&left, &right| {
                remaining_files[left]
                    .modified
                    .cmp(&remaining_files[right].modified)
                    .then_with(|| remaining_files[left].path.cmp(&remaining_files[right].path))
            });
            let mut quota_deleted = 0usize;
            for index in cache_order {
                if report.remaining_bytes <= max_bytes {
                    break;
                }
                let file = &remaining_files[index];
                if remove_profile_file(&file.path) {
                    report.removed += 1;
                    report.freed_bytes = report.freed_bytes.saturating_add(file.size);
                    report.remaining_bytes = report.remaining_bytes.saturating_sub(file.size);
                    quota_deleted += 1;
                }
            }
            if report.remaining_bytes > max_bytes {
                if profile_in_use(root) {
                    tracing::warn!(
                        path = %root.display(),
                        remaining_bytes = report.remaining_bytes,
                        max_bytes,
                        "Chrome profile 超出上限但浏览器仍在运行，暂不整体回收"
                    );
                } else {
                    match fs::remove_dir_all(root) {
                        Ok(()) => {
                            report.removed += remaining_files.len().saturating_sub(quota_deleted);
                            report.freed_bytes =
                                report.freed_bytes.saturating_add(report.remaining_bytes);
                            report.remaining_bytes = 0;
                        }
                        Err(err) => {
                            tracing::warn!(
                                path = %root.display(),
                                %err,
                                "回收超出上限的 Chrome profile 失败"
                            );
                        }
                    }
                }
            }
        }
    }
    report
}

fn log_report(area: &str, report: &CleanupReport) {
    if report.removed > 0 || report.freed_bytes > 0 {
        tracing::info!(
            area,
            removed = report.removed,
            freed_bytes = report.freed_bytes,
            remaining_bytes = report.remaining_bytes,
            "磁盘回收完成"
        );
    }
}

/// 执行一次全量回收（服务启动时和后台周期任务共用）。
pub fn run_once(settings: &Settings) -> GovernanceReport {
    let now = SystemTime::now();
    let downloads_policy = Policy::from_hours_mb(
        settings.disk_downloads_ttl_hours,
        settings.disk_downloads_max_mb,
    );
    let profile_policy = Policy::from_hours_mb(
        settings.disk_profile_ttl_hours,
        settings.disk_profile_max_mb,
    );
    let downloads = reclaim_entries(Path::new(DOWNLOADS_ROOT), &downloads_policy, now);
    log_report("downloads", &downloads);
    let profile_path = douyin_cdp::profile_path_from(&settings.douyin_profile);
    let profile = reclaim_profile(&profile_path, &profile_policy, now);
    log_report("chrome-profile", &profile);
    GovernanceReport { downloads, profile }
}

/// 启动时阻塞回收一次，完成后继续启动服务。
pub async fn reclaim_on_startup(settings: &Settings) -> GovernanceReport {
    let config = settings.clone();
    match tokio::task::spawn_blocking(move || run_once(&config)).await {
        Ok(report) => report,
        Err(err) => {
            tracing::warn!(%err, "启动时磁盘回收失败");
            GovernanceReport::default()
        }
    }
}

/// 按 CACHE_TTL_DAYS 清理过期的转写/功能缓存（0 表示不清理）。
pub async fn prune_cache_once(pool: &SqlitePool, settings: &Settings) -> u64 {
    if settings.cache_ttl_days == 0 {
        return 0;
    }
    let cutoff = crate::util::now_ts() - settings.cache_ttl_days as f64 * 86400.0;
    match crate::repositories::content::prune_older_than(pool, cutoff).await {
        Ok(removed) => {
            if removed > 0 {
                tracing::info!(
                    removed,
                    ttl_days = settings.cache_ttl_days,
                    "过期缓存清理完成"
                );
            }
            removed
        }
        Err(err) => {
            tracing::warn!(%err, "清理过期缓存失败");
            0
        }
    }
}

/// 定期回收；间隔配置为 0 时不启动后台任务。
pub fn spawn_scheduler(settings: Settings, pool: SqlitePool) {
    let minutes = settings.disk_cleanup_interval_minutes;
    if minutes == 0 {
        return;
    }
    let period = Duration::from_secs(minutes.saturating_mul(60));
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // 启动时已回收过一次，跳过 interval 的首个立即触发点。
        interval.tick().await;
        loop {
            interval.tick().await;
            let config = settings.clone();
            match tokio::task::spawn_blocking(move || run_once(&config)).await {
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, "磁盘回收任务异常终止"),
            }
            prune_cache_once(&pool, &settings).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    fn now() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_000_000_000)
    }

    fn hours_ago(hours: u64) -> SystemTime {
        now() - Duration::from_secs(hours * 3600)
    }

    fn write_file(path: &Path, size: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut file = File::create(path).unwrap();
        file.write_all(&vec![b'x'; size]).unwrap();
    }

    fn policy(ttl_hours: Option<u64>, max_bytes: Option<u64>) -> Policy {
        Policy {
            ttl: ttl_hours.map(|hours| Duration::from_secs(hours * 3600)),
            max_bytes,
        }
    }

    #[test]
    fn zero_config_disables_both_limits() {
        let parsed = Policy::from_hours_mb(0, 0);
        assert_eq!(parsed.ttl, None);
        assert_eq!(parsed.max_bytes, None);
    }

    #[test]
    fn downloads_ttl_removes_expired_entries_and_keeps_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("downloads");
        write_file(&root.join("old/video.mp4"), 100);
        write_file(&root.join("fresh/video.mp4"), 120);
        let mtime = |path: &Path| {
            let text = path.to_string_lossy();
            if text.contains("/old/") {
                Some(hours_ago(3))
            } else {
                Some(hours_ago(0))
            }
        };

        let report = reclaim_entries_with(&root, &policy(Some(1), None), now(), &mtime);

        assert!(!root.join("old").exists());
        assert!(root.join("fresh/video.mp4").exists());
        assert_eq!(report.removed, 1);
        assert_eq!(report.freed_bytes, 100);
        assert_eq!(report.remaining_bytes, 120);
    }

    #[test]
    fn downloads_quota_evicts_oldest_entries_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("downloads");
        write_file(&root.join("old/video.mp4"), 100);
        write_file(&root.join("mid/video.mp4"), 100);
        write_file(&root.join("new/video.mp4"), 100);
        let mtime = |path: &Path| {
            let text = path.to_string_lossy();
            if text.contains("/old/") {
                Some(hours_ago(3))
            } else if text.contains("/mid/") {
                Some(hours_ago(2))
            } else {
                Some(hours_ago(1))
            }
        };

        let report = reclaim_entries_with(&root, &policy(None, Some(250)), now(), &mtime);

        assert!(!root.join("old").exists());
        assert!(root.join("mid").exists());
        assert!(root.join("new").exists());
        assert_eq!(report.removed, 1);
        assert_eq!(report.freed_bytes, 100);
        assert_eq!(report.remaining_bytes, 200);
    }

    #[test]
    fn downloads_quota_continues_evicting_until_under_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("downloads");
        write_file(&root.join("a/video.mp4"), 100);
        write_file(&root.join("b/video.mp4"), 100);
        write_file(&root.join("c/video.mp4"), 100);
        let mtime = |path: &Path| {
            let text = path.to_string_lossy();
            if text.contains("/a/") {
                Some(hours_ago(3))
            } else if text.contains("/b/") {
                Some(hours_ago(2))
            } else {
                Some(hours_ago(1))
            }
        };

        let report = reclaim_entries_with(&root, &policy(None, Some(100)), now(), &mtime);

        assert!(!root.join("a").exists());
        assert!(!root.join("b").exists());
        assert!(root.join("c").exists());
        assert_eq!(report.removed, 2);
        assert_eq!(report.freed_bytes, 200);
        assert_eq!(report.remaining_bytes, 100);
    }

    #[test]
    fn downloads_ttl_runs_before_quota() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("downloads");
        write_file(&root.join("expired/video.mp4"), 200);
        write_file(&root.join("kept/video.mp4"), 100);
        let mtime = |path: &Path| {
            let text = path.to_string_lossy();
            if text.contains("/expired/") {
                Some(hours_ago(5))
            } else {
                Some(hours_ago(0))
            }
        };

        let report = reclaim_entries_with(&root, &policy(Some(1), Some(150)), now(), &mtime);

        assert!(!root.join("expired").exists());
        assert!(root.join("kept").exists());
        assert_eq!(report.removed, 1);
        assert_eq!(report.freed_bytes, 200);
        assert_eq!(report.remaining_bytes, 100);
    }

    #[test]
    fn profile_ttl_removes_whole_profile_when_inactive() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profile");
        write_file(&root.join("Default/Cookies"), 50);
        write_file(&root.join("Default/Cache/data_0"), 150);
        let mtime = |_: &Path| Some(hours_ago(5));

        let report = reclaim_profile_with(&root, &policy(Some(1), None), now(), &mtime);

        assert!(!root.exists());
        assert_eq!(report.removed, 2);
        assert_eq!(report.freed_bytes, 200);
        assert_eq!(report.remaining_bytes, 0);
    }

    #[test]
    fn active_profile_ttl_cleans_stale_cache_but_keeps_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profile");
        write_file(&root.join("Default/Cookies"), 50);
        write_file(&root.join("Default/Preferences"), 50);
        write_file(&root.join("Default/Cache/old_entry"), 100);
        write_file(&root.join("Default/Cache/new_entry"), 120);
        let mtime = |path: &Path| {
            let text = path.to_string_lossy();
            if text.contains("Cookies") || text.contains("old_entry") {
                Some(hours_ago(5))
            } else {
                Some(hours_ago(0))
            }
        };

        let report = reclaim_profile_with(&root, &policy(Some(1), None), now(), &mtime);

        assert!(root.join("Default/Cookies").exists());
        assert!(root.join("Default/Preferences").exists());
        assert!(!root.join("Default/Cache/old_entry").exists());
        assert!(root.join("Default/Cache/new_entry").exists());
        assert_eq!(report.removed, 1);
        assert_eq!(report.freed_bytes, 100);
        assert_eq!(report.remaining_bytes, 220);
    }

    #[test]
    fn profile_quota_evicts_oldest_cache_and_keeps_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profile");
        write_file(&root.join("Default/Cookies"), 100);
        write_file(&root.join("Default/Cache/a"), 100);
        write_file(&root.join("Default/Cache/b"), 100);
        write_file(&root.join("Default/Code Cache/c"), 100);
        let mtime = |path: &Path| {
            let text = path.to_string_lossy();
            if text.ends_with("/a") {
                Some(hours_ago(3))
            } else if text.ends_with("/b") {
                Some(hours_ago(2))
            } else if text.ends_with("/c") {
                Some(hours_ago(1))
            } else {
                Some(hours_ago(0))
            }
        };

        let report = reclaim_profile_with(&root, &policy(None, Some(250)), now(), &mtime);

        assert!(root.join("Default/Cookies").exists());
        assert!(!root.join("Default/Cache/a").exists());
        assert!(!root.join("Default/Cache/b").exists());
        assert!(root.join("Default/Code Cache/c").exists());
        assert_eq!(report.removed, 2);
        assert_eq!(report.freed_bytes, 200);
        assert_eq!(report.remaining_bytes, 200);
    }

    #[test]
    fn profile_over_quota_after_cache_purge_is_removed_as_last_resort() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("profile");
        write_file(&root.join("Default/Cookies"), 1000);
        let mtime = |_: &Path| Some(hours_ago(0));

        let report = reclaim_profile_with(&root, &policy(None, Some(100)), now(), &mtime);

        assert!(!root.exists());
        assert_eq!(report.freed_bytes, 1000);
        assert_eq!(report.remaining_bytes, 0);
    }
}
