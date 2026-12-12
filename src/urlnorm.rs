//! 链接规范化：从任意粘贴内容中提取视频链接。
//! 逐字对齐 Python `app.normalize_url` / `_clean_url`。

use regex::Regex;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

fn url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)https?://[^\s<>"'\u{ff0c}\u{3002}\u{ff01}\u{ff1f}\u{3001}\u{ff1b}\u{ff1a}\u{ff09}\u{3011}\u{300b}\u{201d}\u{2019}]+"#).unwrap()
    })
}

fn domain_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?ix)
            ((?:[a-z0-9][a-z0-9-]*\.)+
             (?:com|cn|tv|be|ai|me|net|org|fm|xyz|cc|app|link|video|so|co))
             (?:/[^\s<>"'\u{ff0c}\u{3002}\u{ff01}\u{ff1f}\u{3001}\u{ff1b}\u{ff1a}\u{ff09}\u{3011}\u{300b}\u{201d}\u{2019}]*)?
            "#,
        )
        .unwrap()
    })
}

fn bvid_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(BV[0-9A-Za-z]{10})").unwrap())
}

fn aweme_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:/video/|/share/video/|modal_id=)(\d{10,})").unwrap()
    })
}

const TRAILING: &[char] = &[
    '\u{ff0c}', '。', '！', '？', '、', '；', '：', '）', '】', '》', '\u{201d}', '\u{2019}', '"',
    '\'', '.', ',', ';', ':', '!', '?', ')', ']', '}', '>',
];

/// 去掉粘贴时带进来的中文标点、空白与非法域名。
pub fn clean_url(url: &str) -> String {
    let mut url: String = url.nfkc().collect();
    url = url.replace('\u{200b}', "");
    url = url.trim().to_string();
    // 链接本体只保留 ASCII，避免「链接后面紧跟中文」被拼进路径
    url = url.chars().filter(|c| !c.is_whitespace()).collect();
    url = url.chars().filter(|c| *c <= '\u{7f}').collect();
    url = url.trim_end_matches(TRAILING).to_string();
    if url.is_empty() {
        return String::new();
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        url = format!("https://{url}");
    }
    // 手工 urlsplit：scheme://netloc path?query#fragment
    let (scheme, rest) = match url.split_once("://") {
        Some(v) => v,
        None => return String::new(),
    };
    let (netloc, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    // 手工 urlsplit：先切 fragment，再切 query（与 Python 一致）
    let (tail, fragment) = match tail.find('#') {
        Some(i) => (&tail[..i], Some(&tail[i..])),
        None => (tail, None),
    };
    let (path, query) = match tail.find('?') {
        Some(i) => (&tail[..i], Some(&tail[i..])),
        None => (tail, None),
    };
    let host = netloc.trim().to_string();
    if host.is_empty() || !host.contains('.') {
        return String::new();
    }
    format!(
        "{scheme}://{host}{path}{}{}",
        // urlunsplit 只在 query/fragment 非空时补分隔符
        if query == Some("?") {
            ""
        } else {
            query.unwrap_or("")
        },
        if fragment == Some("#") {
            ""
        } else {
            fragment.unwrap_or("")
        }
    )
}

/// 从任意粘贴内容中提取视频链接。
///
/// 兼容「【标题】https://...」「标题 https://...」「分享文案 + 短链」
/// 以及只粘贴 BV 号的情况。
pub fn normalize_url(raw: &str) -> String {
    let text: String = raw.trim().nfkc().collect();
    if text.is_empty() {
        return String::new();
    }
    if let Some(m) = url_re().find(&text) {
        let cleaned = clean_url(m.as_str());
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    if let Some(m) = domain_re().find(&text) {
        let cleaned = clean_url(&format!("https://{}", m.as_str()));
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    if let Some(m) = bvid_re().find(&text) {
        return format!("https://www.bilibili.com/video/{}", m.as_str());
    }
    String::new()
}

/// 缓存键：B 站视频统一到「BV 号 + 分 P」，去掉分享跟踪参数，
/// 避免同一视频因 `vd_source`、`spm_id_from` 等参数产生多份内容/总结缓存。
/// 其他平台维持原 URL。
pub fn cache_key(url: &str) -> String {
    let lower = url.to_lowercase();
    if lower.contains("douyin.com") || lower.contains("iesdouyin.com") {
        if let Some(id) = aweme_id_of(url) {
            return format!("https://www.douyin.com/video/{id}");
        }
    }
    if !lower.contains("bilibili.com") {
        return url.to_string();
    }
    let Some(bvid) = bvid_of(url) else {
        return url.to_string();
    };
    let page = url
        .split_once('?')
        .map(|(_, query)| query.split('#').next().unwrap_or(""))
        .unwrap_or("")
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(k, v)| *k == "p" && !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
        .map(|(_, v)| v.to_string());
    match page {
        Some(p) => format!("https://www.bilibili.com/video/{bvid}?p={p}"),
        None => format!("https://www.bilibili.com/video/{bvid}"),
    }
}

/// 平台识别，对应 `source_api.platform_of`。
pub fn platform_of(url: &str) -> &'static str {
    let lower = url.to_lowercase();
    let host = lower
        .split("://")
        .nth(1)
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(rest))
        .unwrap_or("");
    if host.contains("bilibili.com") || host.contains("b23.tv") {
        "bilibili"
    } else if host.contains("youtube.com") || host.contains("youtu.be") {
        "youtube"
    } else if host.contains("douyin.com") {
        "douyin"
    } else if host.contains("xiaohongshu.com") {
        "xiaohongshu"
    } else if host.contains("xiaoyuzhoufm.com") {
        "podcast"
    } else {
        "other"
    }
}

/// 提取 BV 号，对应 `source_api.bvid_of`。
pub fn bvid_of(url: &str) -> Option<String> {
    bvid_re().find(url).map(|m| m.as_str().to_string())
}

/// 抖音 aweme / video id。
pub fn aweme_id_of(url: &str) -> Option<String> {
    aweme_id_re()
        .captures(url)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}
