//! 哔哩哔哩官方接口：WBI 签名、元信息、播放流、字幕。
//! 对齐 `core/extractor.py` 的 `_bili_native` / `_fetch_bili_audio`。

use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::config::settings;
use crate::domain::opts::round2;
use crate::error::{AppError, AppResult};
use crate::integrations::UA;

const WBI_MIXIN: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

fn bili_headers() -> Vec<(String, String)> {
    let mut headers = vec![
        (
            "referer".to_string(),
            "https://www.bilibili.com".to_string(),
        ),
        ("user-agent".to_string(), UA.to_string()),
    ];
    let cookie = &settings().bilibili_cookie;
    if !cookie.is_empty() {
        headers.push(("cookie".to_string(), cookie.clone()));
    }
    headers
}

const WBI_TTL: Duration = Duration::from_secs(30 * 60);

struct CachedMixin {
    mixin: String,
    at: Instant,
}

fn mixin_cache() -> &'static Mutex<Option<CachedMixin>> {
    static CACHE: OnceLock<Mutex<Option<CachedMixin>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// WBI 混密钥缓存 30 分钟。nav 接口不在字幕热路径上，只有 v2 拿不到字幕时才用。
async fn wbi_mixin(http: &reqwest::Client) -> Option<String> {
    if let Ok(guard) = mixin_cache().lock() {
        if let Some(hit) = guard.as_ref() {
            if hit.at.elapsed() < WBI_TTL && !hit.mixin.is_empty() {
                return Some(hit.mixin.clone());
            }
        }
    }
    let mixin = fetch_mixin(http).await?;
    if let Ok(mut guard) = mixin_cache().lock() {
        *guard = Some(CachedMixin {
            mixin: mixin.clone(),
            at: Instant::now(),
        });
    }
    Some(mixin)
}

async fn fetch_mixin(http: &reqwest::Client) -> Option<String> {
    let mut req = http.get("https://api.bilibili.com/x/web-interface/nav");
    for (k, v) in bili_headers() {
        req = req.header(k, v);
    }
    let nav: Value = req
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    let wbi = nav.get("data")?.get("wbi_img")?;
    let key_of = |u: &str| {
        u.rsplit('/')
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("")
            .to_string()
    };
    let img = key_of(wbi.get("img_url").and_then(Value::as_str).unwrap_or(""));
    let sub = key_of(wbi.get("sub_url").and_then(Value::as_str).unwrap_or(""));
    let raw: Vec<char> = format!("{img}{sub}").chars().collect();
    let mixin: String = WBI_MIXIN
        .iter()
        .filter_map(|&i| raw.get(i).copied())
        .collect::<String>()
        .chars()
        .take(32)
        .collect();
    if mixin.is_empty() {
        None
    } else {
        Some(mixin)
    }
}

fn sign_query(params: &[(&str, &str)], mixin: &str) -> Vec<(String, String)> {
    let mut signed: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let wts = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();
    signed.push(("wts".to_string(), wts.to_string()));
    signed.sort();
    let query = signed
        .iter()
        .map(|(k, v)| format!("{k}={}", urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let w_rid = crate::util::md5_hex(format!("{query}{mixin}").as_bytes());
    signed.push(("w_rid".to_string(), w_rid));
    signed
}

/// 计算 WBI 签名参数；任何一步失败都退回未签名参数。
pub async fn wbi_params(http: &reqwest::Client, params: &[(&str, &str)]) -> Vec<(String, String)> {
    match wbi_mixin(http).await {
        Some(mixin) => sign_query(params, &mixin),
        None => params
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    }
}

/// Python `urllib.parse.urlencode` 的 quote_plus 等价。
fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for b in value.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' => out.push(*b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 官方接口兜底：元信息 + 章节 + 字幕。
pub async fn bili_native(http: &reqwest::Client, url: &str) -> AppResult<Value> {
    let bvid = crate::urlnorm::bvid_of(url);
    let aid = query_param(url, "aid");
    let params: Vec<(&str, String)> = match &bvid {
        Some(b) => vec![("bvid", b.clone())],
        None => vec![("aid", aid.unwrap_or_default())],
    };
    let mut req = http.get("https://api.bilibili.com/x/web-interface/view");
    for (k, v) in bili_headers() {
        req = req.header(k, v);
    }
    req = req.query(&params);
    let view: Value = req
        .timeout(Duration::from_secs(5))
        .send()
        .await?
        .json()
        .await?;
    if view.get("code").and_then(Value::as_i64) != Some(0) {
        return Err(AppError::ExternalService(
            view.get("message")
                .and_then(Value::as_str)
                .unwrap_or("哔哩哔哩接口解析失败")
                .to_string(),
        ));
    }
    let data = view.get("data").cloned().unwrap_or(Value::Null);

    let page_no: i64 = query_param(url, "p")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let pages = data
        .get("pages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cid = pages
        .get((page_no - 1).max(0) as usize)
        .filter(|_| page_no > 0 && (page_no as usize) <= pages.len())
        .and_then(|p| p.get("cid"))
        .cloned()
        .or_else(|| data.get("cid").cloned())
        .unwrap_or(json!(0));

    let bvid_str = data
        .get("bvid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let cid_str = value_to_string(&cid);
    // 先走免签名的 player/v2：少一次 nav 往返。只有它没给字幕时才补 WBI。
    let fast = player_payload(
        http,
        "https://api.bilibili.com/x/player/v2",
        &[
            ("bvid".to_string(), bvid_str.clone()),
            ("cid".to_string(), cid_str.clone()),
        ],
    )
    .await;
    let fast_pair = if let Some(pdata) = fast
        .as_ref()
        .ok()
        .filter(|p| !subtitle_tracks(p).is_empty())
    {
        let pair = read_player(http, pdata).await;
        if pair.1.is_empty() {
            None
        } else {
            Some(pair)
        }
    } else {
        None
    };
    let (chapters, subtitles) = if let Some(pair) = fast_pair {
        pair
    } else {
        let signed = wbi_params(
            http,
            &[("bvid", bvid_str.as_str()), ("cid", cid_str.as_str())],
        )
        .await;
        let wbi = player_payload(http, "https://api.bilibili.com/x/player/wbi/v2", &signed).await;
        if let Some(pdata) = wbi.as_ref().ok().filter(|p| !subtitle_tracks(p).is_empty()) {
            read_player(http, pdata).await
        } else if let Ok(pdata) = fast.as_ref() {
            read_player(http, pdata).await
        } else if let Ok(pdata) = wbi.as_ref() {
            read_player(http, pdata).await
        } else {
            (Vec::new(), Vec::new())
        }
    };

    let url_out = match data.get("bvid").and_then(Value::as_str) {
        Some(b) if !b.is_empty() => format!("https://www.bilibili.com/video/{b}"),
        _ => url.to_string(),
    };
    Ok(json!({
        "url": url_out,
        "platform": "bilibili",
        "videoId": data.get("bvid").and_then(Value::as_str).unwrap_or(""),
        "title": data.get("title").and_then(Value::as_str).unwrap_or(""),
        "cover": data.get("pic").and_then(Value::as_str).unwrap_or(""),
        "author": data.get("owner").and_then(|o| o.get("name")).and_then(Value::as_str).unwrap_or(""),
        "duration": data.get("duration").and_then(Value::as_i64).unwrap_or_default(),
        "publishedDate": data.get("pubdate").map(|v| v.to_string()).unwrap_or_default(),
        "description": data.get("desc").and_then(Value::as_str).unwrap_or(""),
        "chapters": chapters,
        "subtitles": subtitles,
        "subtitleSource": if subtitles.is_empty() { "" } else { "bilibili" },
    }))
}

async fn player_payload(
    http: &reqwest::Client,
    endpoint: &str,
    query: &[(String, String)],
) -> AppResult<Value> {
    let mut req = http.get(endpoint);
    for (k, v) in bili_headers() {
        req = req.header(k, v);
    }
    let player: Value = req
        .query(query)
        .timeout(Duration::from_secs(5))
        .send()
        .await?
        .json()
        .await?;
    if player.get("code").and_then(Value::as_i64) != Some(0) {
        return Err(AppError::ExternalService(
            player
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("播放器接口失败")
                .to_string(),
        ));
    }
    Ok(player.get("data").cloned().unwrap_or(Value::Null))
}

fn subtitle_tracks(pdata: &Value) -> Vec<Value> {
    pdata
        .get("subtitle")
        .and_then(|s| s.get("subtitles"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

async fn read_player(http: &reqwest::Client, pdata: &Value) -> (Vec<Value>, Vec<Value>) {
    let mut chapters = Vec::new();
    if let Some(Value::Array(points)) = pdata.get("view_points") {
        for ch in points {
            chapters.push(json!({
                "start": ch.get("from").and_then(Value::as_f64).unwrap_or_default(),
                "end": ch.get("to").and_then(Value::as_f64).unwrap_or_default(),
                "title": ch.get("content").and_then(Value::as_str).unwrap_or(""),
                "imgUrl": ch.get("imgUrl").and_then(Value::as_str).unwrap_or(""),
            }));
        }
    }
    let tracks = subtitle_tracks(pdata);
    let Some(track) = pick_bili_track(&tracks) else {
        return (chapters, Vec::new());
    };
    let mut sub_url = track
        .get("subtitle_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if sub_url.is_empty() {
        return (chapters, Vec::new());
    }
    if sub_url.starts_with("//") {
        sub_url = format!("https:{sub_url}");
    }
    let Ok(resp) = http
        .get(&sub_url)
        .timeout(Duration::from_secs(5))
        .send()
        .await
    else {
        return (chapters, Vec::new());
    };
    let Ok(rows) = resp.json::<Value>().await else {
        return (chapters, Vec::new());
    };
    let mut subtitles = Vec::new();
    if let Some(Value::Array(body)) = rows.get("body") {
        for r in body {
            let text = r
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if text.is_empty() {
                continue;
            }
            let start = r.get("from").and_then(Value::as_f64).unwrap_or_default();
            let end = r.get("to").and_then(Value::as_f64).unwrap_or_default();
            subtitles.push(json!({ "start": round2(start), "end": round2(end), "text": text }));
        }
    }
    (chapters, subtitles)
}

fn pick_bili_track(tracks: &[Value]) -> Option<Value> {
    if tracks.is_empty() {
        return None;
    }
    for lang in ["zh-CN", "zh-Hans", "ai-zh", "zh"] {
        for track in tracks {
            if track.get("lan").and_then(Value::as_str) == Some(lang) {
                return Some(track.clone());
            }
        }
    }
    Some(tracks[0].clone())
}

fn query_param(url: &str, key: &str) -> Option<String> {
    let (_, q) = url.split_once('?')?;
    let q = q.split('#').next().unwrap_or(q);
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=')?;
        if k == key {
            return Some(
                percent_encoding::percent_decode_str(v)
                    .decode_utf8_lossy()
                    .into_owned(),
            );
        }
    }
    None
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 转写用的音频：选码率最低的音轨，下载量通常只有最高音质的几分之一。
pub async fn speech_audio_url(http: &reqwest::Client, url: &str) -> AppResult<String> {
    let (play, _data) = playurl(http, url).await?;
    let audios = play
        .get("dash")
        .and_then(|d| d.get("audio"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    pick_speech_audio(&audios)
        .and_then(|a| a.get("baseUrl").and_then(Value::as_str).map(str::to_string))
        .filter(|u| !u.is_empty())
        .ok_or_else(|| AppError::ExternalService("无法获取音频流".into()))
}

/// 解析 DASH 音频流地址（免登录，最高音质，供下载）。
pub async fn best_audio_url(http: &reqwest::Client, url: &str) -> AppResult<String> {
    let (play, _data) = playurl(http, url).await?;
    let audios = play
        .get("dash")
        .and_then(|d| d.get("audio"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if audios.is_empty() {
        return Err(AppError::ExternalService("无法获取音频流".into()));
    }
    let best = audios
        .iter()
        .max_by_key(|a| {
            a.get("bandwidth")
                .and_then(Value::as_i64)
                .unwrap_or_default()
        })
        .unwrap();
    Ok(best
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string())
}

fn pick_speech_audio(audios: &[Value]) -> Option<&Value> {
    audios.iter().min_by_key(|a| {
        let bw = a.get("bandwidth").and_then(Value::as_i64).unwrap_or(0);
        if bw <= 0 {
            i64::MAX
        } else {
            bw
        }
    })
}

/// 取 view+playurl 结果，供音频下载与截图/下载模块复用。
pub async fn playurl(http: &reqwest::Client, url: &str) -> AppResult<(Value, Value)> {
    let bvid = crate::urlnorm::bvid_of(url)
        .ok_or_else(|| AppError::InvalidInput("无法识别 BV 号".into()))?;
    let page_no: i64 = query_param(url, "p")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let mut req = http.get("https://api.bilibili.com/x/web-interface/view");
    for (k, v) in bili_headers() {
        req = req.header(k, v);
    }
    let view: Value = req
        .query(&[("bvid", bvid.as_str())])
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .json()
        .await?;
    if view.get("code").and_then(Value::as_i64) != Some(0) {
        return Err(AppError::ExternalService(
            view.get("message")
                .and_then(Value::as_str)
                .unwrap_or("无法获取视频信息")
                .to_string(),
        ));
    }
    let data = view.get("data").cloned().unwrap_or(Value::Null);
    let pages = data
        .get("pages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cid = if page_no > 0 && (page_no as usize) <= pages.len() {
        pages[page_no as usize - 1].get("cid").cloned()
    } else {
        data.get("cid").cloned()
    }
    .unwrap_or(json!(0));
    let mut req = http.get("https://api.bilibili.com/x/player/playurl");
    for (k, v) in bili_headers() {
        req = req.header(k, v);
    }
    let cid_str = value_to_string(&cid);
    let play: Value = req
        .query(&[
            ("bvid", bvid.as_str()),
            ("cid", cid_str.as_str()),
            ("fnval", "16"),
            ("fourk", "1"),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .json()
        .await?;
    let out = json!({
        "dash": play.get("data").and_then(|d| d.get("dash")).cloned().unwrap_or(Value::Null),
    });
    Ok((out, data))
}

#[cfg(test)]
mod tests {
    use super::pick_speech_audio;
    use serde_json::json;

    #[test]
    fn speech_audio_picks_lowest_bandwidth() {
        let audios = vec![
            json!({"bandwidth": 192000, "baseUrl": "hi"}),
            json!({"bandwidth": 64000, "baseUrl": "lo"}),
            json!({"bandwidth": 0, "baseUrl": "unknown"}),
        ];
        let pick = pick_speech_audio(&audios).unwrap();
        assert_eq!(pick.get("baseUrl").and_then(|v| v.as_str()), Some("lo"));
    }
}
