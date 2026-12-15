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
    RE.get_or_init(|| Regex::new(r"(?i)(?:/video/|/share/video/|modal_id=)(\d{10,})").unwrap())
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

/// 分 P 序号。没有 `p`、或 `p=1` 时都视为第 1 集。
pub fn page_of(url: &str) -> i64 {
    let Some((_, query)) = url.split_once('?') else {
        return 1;
    };
    let query = query.split('#').next().unwrap_or("");
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key == "p" && !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()) {
            return value.parse::<i64>().unwrap_or(1).max(1);
        }
    }
    1
}

/// B 站分集的稳定地址。第 1 集不带 `p`，与单集视频的缓存键一致。
pub fn bili_canonical(bvid: &str, page: i64) -> String {
    if page > 1 {
        format!("https://www.bilibili.com/video/{bvid}?p={page}")
    } else {
        format!("https://www.bilibili.com/video/{bvid}")
    }
}

/// 缓存键：B 站视频统一到「BV 号 + 分 P」，去掉分享跟踪参数，
/// 避免同一视频因 `vd_source`、`spm_id_from` 等参数产生多份内容/总结缓存。
/// `p=1` 与不带 `p` 视为同一集。其他平台维持原 URL。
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
    bili_canonical(&bvid, page_of(url))
}

/// 稳定的存储地址：B 站/抖音压成缓存键，其它平台保留原样。
pub fn stable_url(url: &str) -> String {
    match platform_of(url) {
        "bilibili" | "douyin" => cache_key(url),
        _ => url.to_string(),
    }
}

/// 从一段粘贴文本里取出全部视频链接，按出现顺序去重。
///
/// B 站与抖音会收成稳定地址，因此同一视频的分享参数不会被当成两条。
/// 已经出现在链接里的 BV 号不会再单独补一条第 1 集。
pub fn normalize_urls(raw: &str) -> Vec<String> {
    let text: String = raw.trim().nfkc().collect();
    if text.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(usize, String)> = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for matched in url_re().find_iter(&text) {
        let cleaned = clean_url(matched.as_str());
        if cleaned.is_empty() {
            continue;
        }
        spans.push((matched.start(), matched.end()));
        found.push((matched.start(), cleaned));
    }
    for matched in bvid_re().find_iter(&text) {
        let start = matched.start();
        let end = matched.end();
        let inside_url = spans
            .iter()
            .any(|(span_start, span_end)| start >= *span_start && end <= *span_end);
        if inside_url {
            continue;
        }
        found.push((
            start,
            format!("https://www.bilibili.com/video/{}", matched.as_str()),
        ));
    }
    found.sort_by_key(|(pos, _)| *pos);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, url) in found {
        let stored = stable_url(&url);
        if stored.is_empty() || !seen.insert(stored.clone()) {
            continue;
        }
        out.push(stored);
    }
    out
}

/// 取出主机名：去掉账号、端口和末尾点，并转成小写。
pub fn host_of(url: &str) -> Option<String> {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return None;
    }
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let host = host.trim().trim_end_matches('.');
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

/// 主机名等于根域名，或是它的子域名。`notbilibili.com` 不会命中 `bilibili.com`。
pub fn host_is(host: &str, root: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let root = root.trim().trim_end_matches('.').to_ascii_lowercase();
    !root.is_empty() && (host == root || host.ends_with(&format!(".{root}")))
}

/// 平台识别。只看主机名后缀，避免 `bilibili.com.evil.example` 被当成哔哩哔哩。
pub fn platform_of(url: &str) -> &'static str {
    let Some(host) = host_of(url) else {
        return "other";
    };
    if host_is(&host, "bilibili.com") || host_is(&host, "b23.tv") {
        "bilibili"
    } else if host_is(&host, "youtube.com")
        || host_is(&host, "youtu.be")
        || host_is(&host, "youtube-nocookie.com")
    {
        "youtube"
    } else if host_is(&host, "douyin.com") || host_is(&host, "iesdouyin.com") {
        "douyin"
    } else if host_is(&host, "xiaohongshu.com") {
        "xiaohongshu"
    } else if host_is(&host, "xiaoyuzhoufm.com") {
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

#[cfg(test)]
mod tests {
    use super::{bili_canonical, cache_key, host_is, normalize_urls, page_of, platform_of};

    #[test]
    fn page_one_collapses_to_the_bare_video() {
        let bare = "https://www.bilibili.com/video/BV1gr4y1U7CY";
        let tracked = "https://www.bilibili.com/video/BV1gr4y1U7CY/?spm_id_from=333.337.search-card.all.click&vd_source=7900d5aa6f9b36fd82d8f24205e17275";
        assert_eq!(page_of(tracked), 1);
        assert_eq!(cache_key(tracked), bare);
        assert_eq!(
            cache_key("https://www.bilibili.com/video/BV1gr4y1U7CY?p=1"),
            bare
        );
        assert_eq!(
            cache_key("https://www.bilibili.com/video/BV1gr4y1U7CY?p=2&vd_source=abc"),
            bili_canonical("BV1gr4y1U7CY", 2)
        );
        assert_eq!(
            cache_key("https://www.bilibili.com/video/BV1gr4y1U7CY?p=02"),
            bili_canonical("BV1gr4y1U7CY", 2)
        );
    }

    #[test]
    fn normalize_urls_keeps_every_distinct_video() {
        let tracked = "（ https://www.bilibili.com/video/BV1gr4y1U7CY/?spm_id_from=333.337.search-card.all.click&vd_source=7900d5aa6f9b36fd82d8f24205e17275 ）";
        assert_eq!(
            normalize_urls(tracked),
            vec!["https://www.bilibili.com/video/BV1gr4y1U7CY".to_string()]
        );
        let many = "https://www.bilibili.com/video/BV1gr4y1U7CY?p=2\nhttps://www.bilibili.com/video/BV1xx411c7mD\nBV1yy411c7mD";
        assert_eq!(
            normalize_urls(many),
            vec![
                "https://www.bilibili.com/video/BV1gr4y1U7CY?p=2".to_string(),
                "https://www.bilibili.com/video/BV1xx411c7mD".to_string(),
                "https://www.bilibili.com/video/BV1yy411c7mD".to_string(),
            ]
        );
        let dup = "https://www.bilibili.com/video/BV1xx411c7mD?p=1 https://www.bilibili.com/video/BV1xx411c7mD";
        assert_eq!(normalize_urls(dup).len(), 1);
        assert_eq!(
            normalize_urls("BV1gr4y1U7CY\nhttps://www.bilibili.com/video/BV1xx411c7mD"),
            vec![
                "https://www.bilibili.com/video/BV1gr4y1U7CY".to_string(),
                "https://www.bilibili.com/video/BV1xx411c7mD".to_string(),
            ]
        );
    }

    #[test]
    fn lookalike_hosts_are_not_bilibili_or_douyin() {
        assert_eq!(
            platform_of("https://www.bilibili.com/video/BV1xx411c7mD"),
            "bilibili"
        );
        assert_eq!(platform_of("https://b23.tv/abc"), "bilibili");
        assert_eq!(platform_of("https://v.douyin.com/abc"), "douyin");
        assert_eq!(
            platform_of("https://www.iesdouyin.com/share/video/1"),
            "douyin"
        );
        assert_eq!(
            platform_of("https://www.bilibili.com:443/video/BV1"),
            "bilibili"
        );
        assert_eq!(
            platform_of("https://bilibili.com.evil.example/video/BV1xx411c7mD"),
            "other"
        );
        assert_eq!(
            platform_of("https://notbilibili.com/video/BV1xx411c7mD"),
            "other"
        );
        assert_eq!(
            platform_of("https://evil-douyin.com.attacker.test/video/1"),
            "other"
        );
        assert_eq!(platform_of("https://127.0.0.1/bilibili.com"), "other");
        assert!(host_is("www.bilibili.com", "bilibili.com"));
        assert!(!host_is("notbilibili.com", "bilibili.com"));
        assert!(!host_is("bilibili.com.evil.example", "bilibili.com"));
    }
}
