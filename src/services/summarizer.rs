//! 总结与章节生成：提示词逐字迁移自 `core/summarizer.py`。

use std::sync::Arc;

use serde_json::{json, Value};

use crate::config::Settings;
use crate::domain::chapter;
use crate::domain::opts::take_chars;
use crate::domain::subtitle::Subtitle;
use crate::domain::transcript::{build_transcript, fmt_time};
use crate::services::llm;
use crate::state::AppState;

/// 默认模板（自定义模型）：信息密度接近 BibiGPT 的全文总结。
pub const DEFAULT_TEMPLATE: &str = "按以下结构输出 Markdown，五个小标题必须保持中文原文，不要翻译、改名或省略：
## 摘要
用 3-4 段写成一篇真正的内容摘要，而不是字幕关键词和数据的堆砌。第一段必须先写清这部视频实际在演示什么、演示给谁看、作者由此得出的核心结论；后面按「演示过程 → 主要发现 → 作者强调的限制或反例」组织，覆盖中段和结尾，不要只写开头。每段 120-200 字，只保留能支撑该段论点的细节。模型名、产品名、基准名和数字必须与字幕原文一致，字幕没出现的不要补充，听不清或可能是口误的不要改写成更常见的名称。每段最多附 1 个真实时间点 [mm:ss]。
## 亮点
- 用 8-12 条列出最有价值的观点、方法、数据或案例。每条 50-90 字，必须包含具体信息，不要复述章节标题，也不要与摘要重复；结尾附 1-2 个真实时间点 [mm:ss]。
## 思考
1. 提出 4-6 个由视频内容引申出的深度问题。每个问题下用 \"  - \" 给出 60-120 字的回答，结合视频中的论据说明依据，并附真实时间点 [mm:ss]。
## 术语解释
- 术语：用视频中的原意解释，60-100 字，并附真实时间点 [mm:ss]。只列出视频中实际出现的专业术语；没有则写“无”。不要使用星号或 Markdown 加粗。
## 标签
用空格分隔的 5-8 个 #话题标签，可使用「#主题/子主题」形式，标签要能概括视频主题。";

/// 免费通道专用：输出上限较小，压缩篇幅以保证结构完整。
pub const DEFAULT_TEMPLATE_COMPACT: &str =
    "按以下结构输出 Markdown，五个小标题必须保持中文原文，不要翻译、改名或省略：
## 摘要
用 3 段写成内容摘要，不要堆砌字幕里的型号和数字。第一段写清视频实际在演示什么以及作者的核心结论；后两段写主要发现和限制。每段 100-160 字。模型名、基准名和数字必须与字幕原文一致，不要用常识补全或改写名称。每段最多附 1 个真实时间点 [mm:ss]。
## 亮点
- 用 6-8 条列出最有价值的观点、方法、数据或案例。每条 40-70 字，必须包含具体信息；结尾附 1 个真实时间点 [mm:ss]。
## 思考
1. 提出 3-4 个由视频内容引申出的问题。每个问题下用 \"  - \" 给出 50-90 字的回答，并附真实时间点 [mm:ss]。
## 术语解释
- 术语：用视频中的原意解释，40-80 字。只列出视频中实际出现的专业术语，控制在 4-6 个；没有则写“无”。不要使用星号或 Markdown 加粗。
## 标签
用空格分隔的 5-8 个 #话题标签。";

pub const TEMPLATES: &[(&str, &str)] = &[
    ("default", DEFAULT_TEMPLATE),
    (
        "brief",
        "输出一份精简总结：先用一句话概括主题，再用 5-8 条要点列出最关键的结论，最后给出 3 个 #话题标签。不要展开成长文。",
    ),
    (
        "detailed",
        "输出详细学习笔记，结构为：
## 核心概念
解释视频涉及的关键概念。
## 详细笔记
按主题分成若干小节，保留重要细节、例子、数据和论证过程。
## 结论与行动建议
总结结论，并给出可执行的建议。
## 术语表
列出术语及解释。",
    ),
    (
        "academic",
        "按学术论文摘要的风格输出：
## 研究问题
## 方法与材料
## 主要发现
## 局限
## 启示
语言客观、克制，区分视频作者的观点与事实。",
    ),
    (
        "xiaohongshu",
        "输出一篇小红书风格的笔记：一个带 emoji 的吸睛标题、3-5 个短段落、要点清单、结尾互动问题，以及 5 个 #话题标签。口语化，但不要夸大或编造。",
    ),
    (
        "script",
        "把视频内容改写成可直接口播的短视频脚本：
## 开场钩子
## 主体
按段落给出可念的文案，并在每段开头标注对应时间点。
## 结尾
给出行动号召。语言自然、有节奏。",
    ),
    (
        "custom",
        "严格遵循用户在「额外要求」中给出的写作要求；如果没有额外要求，则按默认结构输出。",
    ),
];

/// 把模型偶发的英文小标题归一化为中文，保证总结结构稳定。
/// 只处理标题行，正文内容保持不变。
pub fn normalize_summary_headings(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    for line in md.lines() {
        let trimmed = line.trim_start();
        let hashes = trimmed.chars().take_while(|c| *c == '#').count();
        let rest = trimmed[hashes..].trim();
        if (1..=4).contains(&hashes) && !rest.is_empty() {
            let title = rest.trim_matches('#').trim().to_lowercase();
            let mapped = if title.contains("summary") || title.contains("tl;dr") {
                Some("摘要")
            } else if title.contains("highlight")
                || title.contains("key point")
                || title.contains("takeaway")
            {
                Some("亮点")
            } else if title.contains("question") || title.contains("q&a") {
                Some("思考")
            } else if title.contains("terminolog")
                || title.contains("glossary")
                || title.contains("key term")
            {
                Some("术语解释")
            } else if title == "tag"
                || title == "tags"
                || title == "hashtag"
                || title == "hashtags"
                || title.starts_with("tag ")
                || title.starts_with("hashtag ")
            {
                Some("标签")
            } else {
                None
            };
            if let Some(name) = mapped {
                out.push_str(&format!("## {name}\n"));
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

pub const LANGUAGE_INSTRUCTIONS: &[(&str, &str)] = &[
    ("auto", "使用与字幕相同的语言输出。"),
    ("zh-CN", "使用简体中文输出。"),
    ("zh-TW", "使用繁體中文輸出。"),
    ("en", "Write the output in English."),
    ("ja", "日本語で出力してください。"),
    ("ko", "한국어로 출력하세요."),
];

pub fn lang_instruction(language: &str) -> &'static str {
    LANGUAGE_INSTRUCTIONS
        .iter()
        .find(|(k, _)| *k == language)
        .map(|(_, v)| *v)
        .unwrap_or(LANGUAGE_INSTRUCTIONS[0].1)
}

fn template_of(name: &str) -> &'static str {
    TEMPLATES
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| *v)
        .unwrap_or(TEMPLATES[0].1)
}

/// 视频元信息块，对应 `summarizer._meta`。
pub fn meta(content: &Value) -> String {
    let description = take_chars(
        content
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or(""),
        500,
    );
    format!(
        "标题：{}\n作者：{}\n时长：{}\n简介：{}",
        content.get("title").and_then(Value::as_str).unwrap_or(""),
        content.get("author").and_then(Value::as_str).unwrap_or(""),
        fmt_time(
            content
                .get("duration")
                .and_then(Value::as_f64)
                .unwrap_or_default()
        ),
        description,
    )
}

fn style_rules(opts: &Value, free_channel: bool) -> String {
    let mut rules: Vec<String> = Vec::new();
    rules.push(
        lang_instruction(
            opts.get("language")
                .and_then(Value::as_str)
                .unwrap_or("auto"),
        )
        .to_string(),
    );
    let detail = opts.get("detailLevel").and_then(Value::as_i64).unwrap_or(2);
    rules.push(if detail <= 1 {
        "整体控制在 600 字以内，只保留最重要的信息。".into()
    } else if detail >= 3 {
        "尽量详尽，目标 2500-4000 字，覆盖所有关键论点、例子、数据与限定条件。".into()
    } else if free_channel {
        "免费通道输出上限较小，整体控制在 1200-1800 字，优先保证五个小节完整收尾。".into()
    } else {
        "整体控制在 1500-2500 字，兼顾完整与易读。".into()
    });
    if opts.get("showEmoji").and_then(Value::as_bool) == Some(false) {
        rules.push("不要使用任何 emoji。".into());
    } else {
        rules.push("可以在亮点开头用少量 emoji 点缀，但不要每句都用。".into());
    }
    if opts.get("showTimestamp").and_then(Value::as_bool) == Some(false) {
        rules.push("不要输出时间戳。".into());
    } else {
        rules.push(
            "时间戳必须来自字幕中真实存在的时间点，格式为 [mm:ss]。摘要每段最多 1 个，用来锚定该段论点；亮点、思考和术语解释再各附时间点。禁止虚构或估算。"
                .into(),
        );
    }
    rules
        .iter()
        .enumerate()
        .map(|(i, r)| format!("{}. {r}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 对应 `summarizer.build_summary_messages`。
pub fn build_summary_messages(
    settings: &Settings,
    content: &Value,
    options: &Value,
    override_ai: Option<&Value>,
) -> Vec<Value> {
    let template = options
        .get("template")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let free_channel = llm::resolve_with(&llm::config_from(settings), override_ai).free_fallback;
    let template_text = if template == "default" && free_channel {
        DEFAULT_TEMPLATE_COMPACT
    } else {
        template_of(template)
    };
    let mut system = format!(
        "你是一名专业的视频内容分析师，参考 BibiGPT 的总结质量标准。用户会给出一个视频的元信息和带时间戳的字幕。
请严格基于字幕内容输出 Markdown，不要编造字幕中没有的信息，不要输出解释性前言或结语。

写作要求：
{}

补充要求：
1. 默认模板的五个小标题必须使用「摘要 / 亮点 / 思考 / 术语解释 / 标签」，保持中文原文，不要翻译、改名或省略。
2. 摘要先抓住视频的核心演示：作者当场做了什么、想说明什么，再写由此得到的结论。不要把主题写成参数表或新闻稿。
3. 事实只来自字幕：模型名、产品名、基准测试名称、百分比和价格必须能在字幕里逐字对上。不要根据常识补全、纠错或替换成更常见的型号；字幕没说的数据不要写。
4. 摘要是连贯论述，不是关键词和数字的清单。一个数字只有在说明该段论点时才保留，不要把所有分数堆进同一段。
5. 覆盖全片脉络，不要只总结开头；如字幕过长被截断，也要覆盖可见内容的不同阶段。
6. 摘要、亮点、思考、术语之间不要互相复制，同一观点只出现一次。
7. 时间戳必须能在字幕中找到对应时间点，禁止虚构、四舍五入或估算。
8. 不要使用星号或 **加粗**。术语名直接写在冒号前面。

输出结构：
{}",
        style_rules(options, free_channel),
        template_text,
    );
    let custom = options
        .get("customPrompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !custom.is_empty() {
        system.push_str(&format!(
            "\n\n用户额外要求：\n{}",
            take_chars(&custom, 2000)
        ));
    }
    let subs = subtitles_of(content);
    let transcript = build_transcript(&subs, llm::transcript_limit_for(settings, override_ai));
    vec![
        json!({ "role": "system", "content": system }),
        json!({ "role": "user", "content": format!("{}\n\n字幕：\n{transcript}", meta(content)) }),
    ]
}

pub fn subtitles_of(content: &Value) -> Vec<Subtitle> {
    content
        .get("subtitles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|s| Subtitle {
            start: s.get("start").and_then(Value::as_f64).unwrap_or_default(),
            end: s.get("end").and_then(Value::as_f64).unwrap_or_default(),
            text: s
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
        .collect()
}

const CHAPTER_SYSTEM: &str =
    "你是视频章节规划专家。根据带时间戳的字幕，把视频划分为 4-10 个语义完整的章节。
只输出一个 JSON 数组，不要输出 Markdown 代码块或任何其他文字。格式：
[{\"title\": \"章节标题\", \"start\": 0, \"end\": 80, \"summary\": \"一句话概括本章内容\"}]
要求：
1. start/end 为秒数，必须来自字幕时间戳，且首尾相接、覆盖全片。
2. 标题精炼（不超过 16 个字），使用与字幕相同的语言。
3. summary 不超过 50 字。";

/// 流式总结。
pub async fn stream_summary(
    state: &Arc<AppState>,
    content: &Value,
    override_ai: Option<Value>,
    options: &Value,
) -> Result<impl futures_util::Stream<Item = crate::error::AppResult<String>>, crate::error::AppError>
{
    let messages = build_summary_messages(&state.settings, content, options, override_ai.as_ref());
    llm::stream_chat(state, messages, 0.4, 3, override_ai).await
}

/// 对应 `summarizer.generate_chapters`。
pub async fn generate_chapters(
    state: &Arc<AppState>,
    content: &Value,
    override_ai: Option<Value>,
    language: &str,
) -> crate::error::AppResult<Vec<Value>> {
    let subs = subtitles_of(content);
    if subs.is_empty() {
        return Ok(Vec::new());
    }
    let limit = 36000.min(llm::transcript_limit_for(
        &state.settings,
        override_ai.as_ref(),
    ));
    let transcript = build_transcript(&subs, limit);
    let messages = vec![
        json!({ "role": "system", "content": format!("{CHAPTER_SYSTEM}\n4. {}", lang_instruction(language)) }),
        json!({ "role": "user", "content": format!("{}\n\n字幕：\n{transcript}", meta(content)) }),
    ];
    let raw = llm::complete(state, messages, 0.2, 3, override_ai).await?;
    let duration = content
        .get("duration")
        .and_then(Value::as_f64)
        .unwrap_or_default();
    Ok(chapter::parse_chapters(&raw, duration))
}
