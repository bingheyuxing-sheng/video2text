//! 行为夹具测试：断言 Rust 实现与 Python 版逐字一致。
//! 夹具由 Python 运行时导出，见 docs/superpowers/plans/ 阶段 0。

use serde_json::{json, Value};
use video2text::domain::{chapter, jsonpayload, opts, subtitle, transcript};
use video2text::urlnorm;

fn fixtures() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/behavior.json");
    let text = std::fs::read_to_string(path).expect("缺少行为夹具文件，请先运行阶段 0 导出");
    serde_json::from_str(&text).expect("夹具 JSON 解析失败")
}

fn f64(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// 递归比较：数字按 f64 容差比较，其余按结构比较。
fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x.as_f64().unwrap_or(0.0) - y.as_f64().unwrap_or(0.0)).abs() < 1e-9
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q))
        }
        _ => a == b,
    }
}

fn subs_from(rows: &[Value]) -> Vec<subtitle::Subtitle> {
    rows.iter()
        .map(|r| subtitle::Subtitle {
            start: f64(r.get("start").unwrap_or(&Value::Null)),
            end: f64(r.get("end").unwrap_or(&Value::Null)),
            text: r
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
        .collect()
}

fn subs_to_json(rows: &[subtitle::Subtitle]) -> Vec<Value> {
    rows.iter().map(|s| s.to_json()).collect()
}

#[test]
fn t01_normalize_url() {
    let f = fixtures();
    for case in f["normalize_url"].as_array().unwrap() {
        let input = case["input"].as_str().unwrap();
        let expected = case["output"].as_str().unwrap();
        assert_eq!(
            urlnorm::normalize_url(input),
            expected,
            "normalize_url 不一致: {input:?}"
        );
    }
}

#[test]
fn t02_clean_summary_options_and_variant() {
    let f = fixtures();
    for case in f["clean_summary_options"].as_array().unwrap() {
        let raw = case.get("raw").filter(|v| !v.is_null());
        let cleaned = opts::clean_summary_options(raw);
        assert!(
            json_eq(&cleaned, &case["opts"]),
            "选项清洗不一致: raw={:?} got={cleaned} want={}",
            case["raw"],
            case["opts"]
        );
        assert_eq!(
            opts::summary_variant(&cleaned),
            case["variant"].as_str().unwrap(),
            "variant 不一致: raw={:?}",
            case["raw"]
        );
    }
    let default = opts::default_summary_options();
    assert_eq!(
        opts::summary_variant(&default),
        f["default_variant"].as_str().unwrap()
    );
}

#[test]
fn t03_cleaners() {
    let f = fixtures();
    for case in f["clean_language"].as_array().unwrap() {
        let raw = case.get("input").cloned();
        assert_eq!(
            opts::clean_language(raw.as_ref()),
            case["output"].as_str().unwrap(),
            "clean_language 不一致: {:?}",
            case["input"]
        );
    }
    for case in f["clean_focus"].as_array().unwrap() {
        let raw = case.get("input").cloned();
        let got = json!(opts::clean_focus(raw.as_ref()));
        assert!(
            json_eq(&got, &case["output"]),
            "clean_focus 不一致: {:?}",
            case["input"]
        );
    }
    for case in f["clean_timestamps"].as_array().unwrap() {
        let raw = case.get("input").cloned();
        let got = json!(opts::clean_timestamps(raw.as_ref()));
        assert!(
            json_eq(&got, &case["output"]),
            "clean_timestamps 不一致: {:?}",
            case["input"]
        );
    }
    for case in f["clean_messages"].as_array().unwrap() {
        let raw = case.get("input").cloned();
        let got = json!(opts::clean_messages(raw.as_ref()));
        assert!(
            json_eq(&got, &case["output"]),
            "clean_messages 不一致: {:?}",
            case["input"]
        );
    }
    for case in f["clean_ai"].as_array().unwrap() {
        let raw = case.get("input").cloned();
        let got = opts::clean_ai(raw.as_ref());
        match &case["output"] {
            Value::Null => assert!(got.is_none(), "clean_ai 应为 None: {:?}", case["input"]),
            want => assert!(
                json_eq(&got.unwrap(), want),
                "clean_ai 不一致: {:?}",
                case["input"]
            ),
        }
    }
    for case in f["clean_cookie"].as_array().unwrap() {
        let raw = case.get("input").cloned();
        assert_eq!(
            opts::clean_cookie(raw.as_ref()),
            case["output"].as_str().unwrap(),
            "clean_cookie 不一致: {:?}",
            case["input"]
        );
    }
    for case in f["chapter_key"].as_array().unwrap() {
        let focus: Vec<String> = case["focus"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            opts::chapter_key(
                case["mode"].as_str().unwrap(),
                case["language"].as_str().unwrap(),
                &focus
            ),
            case["key"].as_str().unwrap()
        );
    }
}

#[test]
fn t04_parse_chapters() {
    let f = fixtures();
    for case in f["parse_chapters"].as_array().unwrap() {
        let got = json!(chapter::parse_chapters(
            case["raw"].as_str().unwrap(),
            f64(&case["duration"])
        ));
        assert!(
            json_eq(&got, &case["output"]),
            "parse_chapters 不一致: {:?}",
            case["raw"]
        );
    }
}

#[test]
fn t05_even_chapters() {
    let f = fixtures();
    for case in f["even_chapters"].as_array().unwrap() {
        let got = json!(chapter::even_chapters(
            &case["content"],
            f64(&case["count"]) as i64
        ));
        assert!(
            json_eq(&got, &case["output"]),
            "even_chapters 不一致: {:?}",
            case["content"]
        );
    }
}

#[test]
fn t06_json_payload() {
    let f = fixtures();
    for case in f["json_payload"].as_array().unwrap() {
        let got = jsonpayload::json_payload(case["raw"].as_str().unwrap());
        match &case["output"] {
            Value::Null => assert!(got.is_none(), "json_payload 应为 None: {:?}", case["raw"]),
            want => assert!(
                json_eq(&got.unwrap(), want),
                "json_payload 不一致: {:?}",
                case["raw"]
            ),
        }
    }
}

#[test]
fn t07_subtitle_parsers() {
    let f = fixtures();
    for case in f["ts"].as_array().unwrap() {
        assert!(
            (subtitle::ts(case["input"].as_str().unwrap()) - f64(&case["output"])).abs() < 1e-9,
            "_ts 不一致: {:?}",
            case["input"]
        );
    }
    for case in f["merge"].as_array().unwrap() {
        let rows = subs_from(case["input"].as_array().unwrap());
        let got = json!(subs_to_json(&subtitle::merge(rows)));
        assert!(
            json_eq(&got, &case["output"]),
            "_merge 不一致: {:?}",
            case["input"]
        );
    }
    let case = &f["parse_json3"];
    let got = json!(subs_to_json(&subtitle::parse_json3(
        case["input"].as_str().unwrap()
    )));
    assert!(json_eq(&got, &case["output"]), "_parse_json3 不一致");
    let case = &f["parse_vtt"];
    let got = json!(subs_to_json(&subtitle::parse_vtt(
        case["input"].as_str().unwrap()
    )));
    assert!(
        json_eq(&got, &case["output"]),
        "_parse_vtt 不一致: got={got}"
    );
}

#[test]
fn t08_platform_and_bvid() {
    let f = fixtures();
    for case in f["platform_of"].as_array().unwrap() {
        assert_eq!(
            urlnorm::platform_of(case["input"].as_str().unwrap()),
            case["output"].as_str().unwrap()
        );
    }
    for case in f["bvid_of"].as_array().unwrap() {
        let got = urlnorm::bvid_of(case["input"].as_str().unwrap());
        match &case["output"] {
            Value::Null => assert!(got.is_none(), "bvid_of 应为 None: {:?}", case["input"]),
            want => assert_eq!(got.unwrap(), want.as_str().unwrap()),
        }
    }
}

#[test]
fn t10_llm_resolve() {
    let f = fixtures();
    let defaults = video2text::services::llm::LlmConfig {
        base_url: "https://api.example.com/v1".into(),
        api_key: "sk-default".into(),
        model: "gpt-4o-mini".into(),
        free_fallback: false,
    };
    for case in f["llm_resolve"].as_array().unwrap() {
        let ov = case.get("override").filter(|v| !v.is_null());
        let got = video2text::services::llm::resolve_with(&defaults, ov);
        let want = &case["output"];
        assert_eq!(
            got.base_url,
            want["baseUrl"].as_str().unwrap(),
            "resolve baseUrl: {ov:?}"
        );
        assert_eq!(
            got.api_key,
            want["apiKey"].as_str().unwrap(),
            "resolve apiKey: {ov:?}"
        );
        assert_eq!(
            got.model,
            want["model"].as_str().unwrap(),
            "resolve model: {ov:?}"
        );
        assert_eq!(
            got.free_fallback,
            want["freeFallback"].as_bool().unwrap(),
            "resolve fallback: {ov:?}"
        );
        assert_eq!(
            video2text::services::llm::transcript_limit_with(&defaults, ov),
            case["transcriptLimit"].as_u64().unwrap() as usize
        );
        assert_eq!(
            video2text::services::llm::endpoint(&got),
            case["endpoint"].as_str().unwrap()
        );
    }
}

#[test]
fn t09_transcript_format() {
    let f = fixtures();
    for case in f["fmt_time"].as_array().unwrap() {
        assert_eq!(
            transcript::fmt_time(f64(&case["input"])),
            case["output"].as_str().unwrap()
        );
    }
    for case in f["build_transcript"].as_array().unwrap() {
        let subs = subs_from(case["subtitles"].as_array().unwrap());
        assert_eq!(
            transcript::build_transcript(&subs, f64(&case["limit"]) as usize),
            case["output"].as_str().unwrap()
        );
    }
}
