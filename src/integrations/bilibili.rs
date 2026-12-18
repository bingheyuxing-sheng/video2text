//! 哔哩哔哩官方接口：WBI 签名、元信息、播放流、字幕。
//! 对齐 `core/extractor.py` 的 `_bili_native` / `_fetch_bili_audio`。

use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::config::Settings;
use crate::domain::opts::round2;
use crate::error::{AppError, AppResult};
use crate::integrations::UA;

const WBI_MIXIN: [usize; 64] = [
    46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49, 33, 9, 42, 19, 29,
    28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40, 61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25,
    54, 21, 56, 59, 6, 63, 57, 62, 11, 36, 20, 34, 44, 52,
];

fn bili_headers(settings: &Settings) -> Vec<(String, String)> {
    let mut headers = vec![
        (
            "referer".to_string(),
            "https://www.bilibili.com".to_string(),
        ),
        ("user-agent".to_string(), UA.to_string()),
    ];
    let cookie = &settings.bilibili_cookie;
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
async fn wbi_mixin(settings: &Settings, http: &reqwest::Client) -> Option<String> {
    if let Ok(guard) = mixin_cache().lock() {
        if let Some(hit) = guard.as_ref() {
            if hit.at.elapsed() < WBI_TTL && !hit.mixin.is_empty() {
                return Some(hit.mixin.clone());
            }
        }
    }
    let mixin = fetch_mixin(settings, http).await?;
    if let Ok(mut guard) = mixin_cache().lock() {
        *guard = Some(CachedMixin {
            mixin: mixin.clone(),
            at: Instant::now(),
        });
    }
    Some(mixin)
}

async fn fetch_mixin(settings: &Settings, http: &reqwest::Client) -> Option<String> {
    let mut req = http.get("https://api.bilibili.com/x/web-interface/nav");
    for (k, v) in bili_headers(settings) {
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
pub async fn wbi_params(
    settings: &Settings,
    http: &reqwest::Client,
    params: &[(&str, &str)],
) -> Vec<(String, String)> {
    match wbi_mixin(settings, http).await {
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
pub async fn bili_native(
    settings: &Settings,
    http: &reqwest::Client,
    url: &str,
) -> AppResult<Value> {
    let bvid = crate::urlnorm::bvid_of(url);
    let aid = query_param(url, "aid");
    let params: Vec<(&str, String)> = match &bvid {
        Some(b) => vec![("bvid", b.clone())],
        None => vec![("aid", aid.unwrap_or_default())],
    };
    let mut req = http.get("https://api.bilibili.com/x/web-interface/view");
    for (k, v) in bili_headers(settings) {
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
        settings,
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
            settings,
            http,
            &[("bvid", bvid_str.as_str()), ("cid", cid_str.as_str())],
        )
        .await;
        let wbi = player_payload(
            settings,
            http,
            "https://api.bilibili.com/x/player/wbi/v2",
            &signed,
        )
        .await;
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

    let target = page_target(&data, url);
    let series_title = text_of(data.get("title"));
    let url_out = if !target.url.is_empty() {
        target.url
    } else if let Some(b) = data
        .get("bvid")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        crate::urlnorm::bili_canonical(b, 1)
    } else {
        url.to_string()
    };
    let title = if !target.title.is_empty() {
        target.title
    } else {
        series_title.clone()
    };
    let duration = if target.duration > 0 {
        target.duration
    } else {
        data.get("duration")
            .and_then(Value::as_i64)
            .unwrap_or_default()
    };
    Ok(json!({
        "url": url_out,
        "platform": "bilibili",
        "videoId": data.get("bvid").and_then(Value::as_str).unwrap_or(""),
        "title": title,
        "seriesTitle": if target.series.is_empty() { series_title } else { target.series },
        "page": target.page,
        "pageCount": target.page_count,
        "cover": data.get("pic").and_then(Value::as_str).unwrap_or(""),
        "author": data.get("owner").and_then(|o| o.get("name")).and_then(Value::as_str).unwrap_or(""),
        "duration": duration,
        "publishedDate": data.get("pubdate").map(|v| v.to_string()).unwrap_or_default(),
        "description": data.get("desc").and_then(Value::as_str).unwrap_or(""),
        "chapters": chapters,
        "subtitles": subtitles,
        "subtitleSource": if subtitles.is_empty() { "" } else { "bilibili" },
    }))
}

async fn player_payload(
    settings: &Settings,
    http: &reqwest::Client,
    endpoint: &str,
    query: &[(String, String)],
) -> AppResult<Value> {
    let mut req = http.get(endpoint);
    for (k, v) in bili_headers(settings) {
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
pub async fn speech_audio_url(
    settings: &Settings,
    http: &reqwest::Client,
    url: &str,
) -> AppResult<String> {
    let (play, _data) = playurl(settings, http, url).await?;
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

/// 当前这一集在整部视频里的位置，供下载文件名和缓存地址使用。
#[derive(Clone, Debug)]
pub struct PageTarget {
    pub page: i64,
    pub page_count: usize,
    pub title: String,
    pub series: String,
    pub duration: i64,
    pub url: String,
}

struct EpisodeRow {
    page: i64,
    cid: i64,
    title: String,
    duration: i64,
    bvid: String,
    url: String,
    section: String,
}

fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn i64_of(value: Option<&Value>) -> i64 {
    value.and_then(Value::as_i64).unwrap_or(0)
}

/// 这一条视频自己的分 P。右侧「视频选集」在单 BV 多 P 时就是这份列表。
fn rows_from_pages(data: &Value) -> Vec<EpisodeRow> {
    let bvid = text_of(data.get("bvid"));
    let Some(pages) = data.get("pages").and_then(Value::as_array) else {
        return Vec::new();
    };
    if bvid.is_empty() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        let number = i64_of(page.get("page")).max(0);
        let number = if number == 0 {
            index as i64 + 1
        } else {
            number
        };
        let part = text_of(page.get("part"));
        let title = if part.is_empty() {
            format!("第{number}集")
        } else {
            part
        };
        rows.push(EpisodeRow {
            page: number,
            cid: i64_of(page.get("cid")),
            title,
            duration: i64_of(page.get("duration")),
            bvid: bvid.clone(),
            url: crate::urlnorm::bili_canonical(&bvid, number),
            section: String::new(),
        });
    }
    rows.sort_by_key(|row| row.page);
    rows
}

fn episode_page_number(episode: &Value) -> i64 {
    match episode.get("page") {
        Some(Value::Object(page)) => i64_of(page.get("page")).max(1),
        Some(Value::Number(number)) => number.as_i64().unwrap_or(1).max(1),
        _ => 1,
    }
}

/// 合集（ugc_season）。有的选集不是分 P，而是多条独立视频。
fn rows_from_season(data: &Value) -> Vec<EpisodeRow> {
    let Some(sections) = data
        .get("ugc_season")
        .and_then(|season| season.get("sections"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for section in sections {
        let section_title = text_of(section.get("title"));
        let Some(episodes) = section.get("episodes").and_then(Value::as_array) else {
            continue;
        };
        for episode in episodes {
            let bvid = text_of(episode.get("bvid"));
            let bvid = if bvid.is_empty() {
                text_of(episode.get("arc").and_then(|arc| arc.get("bvid")))
            } else {
                bvid
            };
            if bvid.is_empty() {
                continue;
            }
            let number = episode_page_number(episode);
            let part = episode
                .get("page")
                .and_then(|page| page.get("part"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let mut title = text_of(episode.get("title"));
            if title.is_empty() {
                title = text_of(episode.get("arc").and_then(|arc| arc.get("title")));
            }
            if number > 1 && !part.is_empty() {
                title = part;
            }
            if title.is_empty() {
                title = format!("第{}集", rows.len() + 1);
            }
            let duration = episode
                .get("page")
                .and_then(|page| page.get("duration"))
                .and_then(Value::as_i64)
                .or_else(|| {
                    episode
                        .get("arc")
                        .and_then(|arc| arc.get("duration"))
                        .and_then(Value::as_i64)
                })
                .unwrap_or(0);
            rows.push(EpisodeRow {
                page: number,
                cid: i64_of(episode.get("cid")),
                title,
                duration,
                url: crate::urlnorm::bili_canonical(&bvid, number),
                bvid,
                section: section_title.clone(),
            });
        }
    }
    rows
}

fn row_from_root(data: &Value) -> Option<EpisodeRow> {
    let bvid = text_of(data.get("bvid"));
    if bvid.is_empty() {
        return None;
    }
    let title = text_of(data.get("title"));
    Some(EpisodeRow {
        page: 1,
        cid: i64_of(data.get("cid")),
        title: if title.is_empty() {
            bvid.clone()
        } else {
            title
        },
        duration: i64_of(data.get("duration")),
        url: crate::urlnorm::bili_canonical(&bvid, 1),
        bvid,
        section: String::new(),
    })
}

fn current_pages(data: &Value) -> Vec<EpisodeRow> {
    let pages = rows_from_pages(data);
    if !pages.is_empty() {
        return pages;
    }
    row_from_root(data).into_iter().collect()
}

/// 解析「这一条链接对应哪一集」。只看当前 BV 的分 P，不跳到合集里的其他视频。
pub fn page_target(data: &Value, url: &str) -> PageTarget {
    let rows = current_pages(data);
    let series = text_of(data.get("title"));
    if rows.is_empty() {
        return PageTarget {
            page: crate::urlnorm::page_of(url),
            page_count: 0,
            title: series.clone(),
            series,
            duration: 0,
            url: String::new(),
        };
    }
    let want = crate::urlnorm::page_of(url);
    let pick = rows.iter().find(|row| row.page == want).unwrap_or(&rows[0]);
    let count = rows.len();
    let title = if count > 1 {
        pick.title.clone()
    } else if !series.is_empty() {
        series.clone()
    } else {
        pick.title.clone()
    };
    PageTarget {
        page: pick.page,
        page_count: count,
        title,
        series,
        duration: if pick.duration > 0 {
            pick.duration
        } else {
            i64_of(data.get("duration"))
        },
        url: pick.url.clone(),
    }
}

fn row_json(row: &EpisodeRow) -> Value {
    json!({
        "page": row.page,
        "cid": row.cid,
        "title": row.title,
        "duration": row.duration,
        "bvid": row.bvid,
        "url": row.url,
        "section": row.section,
    })
}

/// 选集：分 P 与合集里更长的那一份，对应播放器右侧列表。
pub fn series_payload(data: &Value) -> Value {
    let pages = rows_from_pages(data);
    let season = rows_from_season(data);
    let from_season = season.len() > pages.len();
    let rows = if from_season {
        season
    } else if !pages.is_empty() {
        pages
    } else {
        row_from_root(data).into_iter().collect()
    };
    let series_title = text_of(data.get("title"));
    let season_title = text_of(
        data.get("ugc_season")
            .and_then(|season| season.get("title")),
    );
    let title = if from_season && !season_title.is_empty() {
        season_title
    } else {
        series_title
    };
    let duration: i64 = rows.iter().map(|row| row.duration.max(0)).sum();
    json!({
        "bvid": text_of(data.get("bvid")),
        "title": title,
        "author": text_of(data.get("owner").and_then(|owner| owner.get("name"))),
        "cover": text_of(data.get("pic")),
        "duration": duration,
        "episodes": rows.iter().map(row_json).collect::<Vec<_>>(),
    })
}

async fn fetch_view(settings: &Settings, http: &reqwest::Client, bvid: &str) -> AppResult<Value> {
    let mut req = http.get("https://api.bilibili.com/x/web-interface/view");
    for (key, value) in bili_headers(settings) {
        req = req.header(key, value);
    }
    let view: Value = req
        .query(&[("bvid", bvid)])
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
    Ok(view.get("data").cloned().unwrap_or(Value::Null))
}

/// 拉取播放器右侧的选集。
pub async fn list_episodes(
    settings: &Settings,
    http: &reqwest::Client,
    url: &str,
) -> AppResult<Value> {
    let bvid = crate::urlnorm::bvid_of(url).ok_or_else(|| {
        AppError::InvalidInput("无法识别 BV 号，请粘贴完整的哔哩哔哩视频链接".into())
    })?;
    let data = fetch_view(settings, http, &bvid).await?;
    Ok(series_payload(&data))
}

/// 取 view+playurl 结果，供音频下载与截图/下载模块复用。
pub async fn playurl(
    settings: &Settings,
    http: &reqwest::Client,
    url: &str,
) -> AppResult<(Value, Value)> {
    let bvid = crate::urlnorm::bvid_of(url)
        .ok_or_else(|| AppError::InvalidInput("无法识别 BV 号".into()))?;
    let page_no: i64 = query_param(url, "p")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let mut req = http.get("https://api.bilibili.com/x/web-interface/view");
    for (k, v) in bili_headers(settings) {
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
    for (k, v) in bili_headers(settings) {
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

/// BV 号只有这一种形状。用来挡住播放代理里的路径穿越。
pub fn valid_bvid(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("BV") else {
        return false;
    };
    rest.len() == 10 && rest.chars().all(|c| c.is_ascii_alphanumeric())
}

/// 外链播放器没有跳转接口。这里取一条自带音画的 mp4，交给页面里的 video 拖动。
pub fn progressive_url(play: &Value) -> Option<String> {
    let url = play
        .pointer("/data/durl/0/url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if url.starts_with("https://") {
        Some(url.to_string())
    } else {
        None
    }
}

pub async fn progressive_mp4(
    settings: &Settings,
    http: &reqwest::Client,
    bvid: &str,
    page: i64,
) -> AppResult<String> {
    if !valid_bvid(bvid) {
        return Err(AppError::InvalidInput("无法识别 BV 号".into()));
    }
    let page = page.max(1);
    let data = fetch_view(settings, http, bvid).await?;
    let rows = current_pages(&data);
    let cid = rows
        .iter()
        .find(|row| row.page == page)
        .or_else(|| rows.first())
        .map(|row| row.cid)
        .unwrap_or(0);
    if cid <= 0 {
        return Err(AppError::ExternalService("没有拿到可播放的视频".into()));
    }
    let cid_str = cid.to_string();
    let mut req = http.get("https://api.bilibili.com/x/player/playurl");
    for (key, value) in bili_headers(settings) {
        req = req.header(key, value);
    }
    let play: Value = req
        .query(&[
            ("bvid", bvid),
            ("cid", cid_str.as_str()),
            ("qn", "64"),
            ("fnval", "1"),
            ("platform", "html5"),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| AppError::ExternalService("播放地址获取失败".into()))?
        .json()
        .await
        .map_err(|_| AppError::ExternalService("播放地址获取失败".into()))?;
    if play.get("code").and_then(Value::as_i64) != Some(0) {
        return Err(AppError::ExternalService(
            play.get("message")
                .and_then(Value::as_str)
                .unwrap_or("播放地址获取失败")
                .to_string(),
        ));
    }
    progressive_url(&play).ok_or_else(|| AppError::ExternalService("没有拿到可播放的视频".into()))
}

#[cfg(test)]
mod tests {
    use super::{page_target, pick_speech_audio, progressive_url, series_payload, valid_bvid};
    use serde_json::json;

    #[test]
    fn bvid_and_progressive_url_reject_anything_else() {
        assert!(valid_bvid("BV1GJ411x7h7"));
        assert!(!valid_bvid("BV1"));
        assert!(!valid_bvid("BV1GJ411x7h7extra"));
        assert!(!valid_bvid("../etc/passwd"));
        let play = json!({ "data": { "durl": [{ "url": "https://upos.bilivideo.com/a.mp4" }] } });
        assert_eq!(
            progressive_url(&play).as_deref(),
            Some("https://upos.bilivideo.com/a.mp4")
        );
        assert!(progressive_url(
            &json!({ "data": { "durl": [{ "url": "http://127.0.0.1/a.mp4" }] } })
        )
        .is_none());
        assert!(progressive_url(&json!({ "data": {} })).is_none());
    }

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

    fn sample_view() -> serde_json::Value {
        json!({
            "bvid": "BV1gr4y1U7CY",
            "title": "Docker实战教程",
            "pic": "https://example.com/cover.jpg",
            "duration": 1708,
            "owner": { "name": "尚硅谷" },
            "pages": [
                { "page": 1, "cid": 11, "part": "01_教程简介", "duration": 495 },
                { "page": 2, "cid": 22, "part": "02_docker为什么出现", "duration": 1123 },
                { "page": 3, "cid": 33, "part": "03_docker理念简介", "duration": 90 }
            ]
        })
    }

    #[test]
    fn series_lists_every_page_and_keeps_page_one_unpaged() {
        let payload = series_payload(&sample_view());
        let episodes = payload["episodes"].as_array().unwrap();
        assert_eq!(episodes.len(), 3);
        assert_eq!(payload["title"].as_str(), Some("Docker实战教程"));
        assert_eq!(episodes[0]["title"].as_str(), Some("01_教程简介"));
        assert_eq!(
            episodes[0]["url"].as_str(),
            Some("https://www.bilibili.com/video/BV1gr4y1U7CY")
        );
        assert_eq!(
            episodes[1]["url"].as_str(),
            Some("https://www.bilibili.com/video/BV1gr4y1U7CY?p=2")
        );
        assert_eq!(payload["duration"].as_i64(), Some(495 + 1123 + 90));
    }

    #[test]
    fn page_target_uses_part_title_and_part_duration() {
        let data = sample_view();
        let first = page_target(
            &data,
            "https://www.bilibili.com/video/BV1gr4y1U7CY?spm_id_from=1",
        );
        assert_eq!(first.page, 1);
        assert_eq!(first.page_count, 3);
        assert_eq!(first.title, "01_教程简介");
        assert_eq!(first.duration, 495);
        assert_eq!(first.url, "https://www.bilibili.com/video/BV1gr4y1U7CY");

        let second = page_target(&data, "https://www.bilibili.com/video/BV1gr4y1U7CY?p=2");
        assert_eq!(second.title, "02_docker为什么出现");
        assert_eq!(
            second.url,
            "https://www.bilibili.com/video/BV1gr4y1U7CY?p=2"
        );
    }

    #[test]
    fn season_wins_when_it_is_longer_than_pages() {
        let data = json!({
            "bvid": "BV1page",
            "title": "单集标题",
            "pic": "",
            "owner": { "name": "作者" },
            "pages": [{ "page": 1, "cid": 1, "part": "单集标题", "duration": 10 }],
            "ugc_season": {
                "title": "入门合集",
                "sections": [{
                    "title": "基础",
                    "episodes": [
                        {
                            "bvid": "BV1aaaaaaaaa",
                            "cid": 1,
                            "title": "01 介绍",
                            "page": { "page": 1, "part": "01 介绍", "duration": 60 }
                        },
                        {
                            "bvid": "BV1bbbbbbbbb",
                            "cid": 2,
                            "title": "02 实践",
                            "arc": { "duration": 80 },
                            "page": { "page": 1, "part": "02 实践", "duration": 80 }
                        }
                    ]
                }]
            }
        });
        let payload = series_payload(&data);
        assert_eq!(payload["title"].as_str(), Some("入门合集"));
        let episodes = payload["episodes"].as_array().unwrap();
        assert_eq!(episodes.len(), 2);
        assert_eq!(episodes[0]["section"].as_str(), Some("基础"));
        assert_eq!(
            episodes[1]["url"].as_str(),
            Some("https://www.bilibili.com/video/BV1bbbbbbbbb")
        );
        let current = page_target(&data, "https://www.bilibili.com/video/BV1page");
        assert_eq!(current.page_count, 1);
        assert_eq!(current.title, "单集标题");
    }
}
