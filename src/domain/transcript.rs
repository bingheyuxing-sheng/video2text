//! 带时间戳文稿：对齐 `summarizer.fmt_time` / `build_transcript`。

use super::subtitle::Subtitle;

/// 秒 → `mm:ss`，对应 `summarizer.fmt_time`。
pub fn fmt_time(seconds: f64) -> String {
    let seconds = (seconds as i64).max(0);
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

/// 拼接字幕文稿；超长时保留头尾，对应 `summarizer.build_transcript`。
pub fn build_transcript(subtitles: &[Subtitle], limit: usize) -> String {
    let text = subtitles
        .iter()
        .map(|s| format!("[{}] {}", fmt_time(s.start), s.text))
        .collect::<Vec<_>>()
        .join("\n");
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > limit {
        // 超长时保留头尾，避免只截断开头导致结论失真
        let head_n = (limit as f64 * 0.7) as usize;
        let tail_n = (limit as f64 * 0.3) as usize;
        let head: String = chars[..head_n.min(chars.len())].iter().collect();
        let tail: String = chars[chars.len().saturating_sub(tail_n)..].iter().collect();
        return format!("{head}\n...[中间内容省略]...\n{tail}");
    }
    text
}

/// 字幕数组 → 文稿行（供章节文本复用），对应 `features._chapter_text`。
pub fn chapter_text(subtitles: &[Subtitle], start: f64, end: f64, limit: usize) -> String {
    let limit = limit.max(400);
    let text = subtitles
        .iter()
        .filter(|s| s.start >= start && s.start < end)
        .map(|s| format!("[{}] {}", fmt_time(s.start), s.text))
        .collect::<Vec<_>>()
        .join("\n");
    text.chars().take(limit).collect()
}
