//! 健康检查：保留旧字段，补充能力探测。

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use serde_json::json;

use crate::state::AppState;
use crate::util::{now_ts, tool_exists};

pub async fn health(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let db_ok = sqlx::query_scalar::<_, i64>("SELECT 1")
        .fetch_one(&state.db)
        .await
        .is_ok();
    Json(json!({
        "ok": true,
        "model": state.settings.model,
        "baseUrl": state.settings.openai_base_url,
        "freeFallback": state.settings.free_fallback,
        "db": db_ok,
        "serverTime": now_ts(),
        "tools": {
            "ytDlp": tool_exists("yt-dlp"),
            "ffmpeg": tool_exists("ffmpeg"),
            "ffprobe": tool_exists("ffprobe"),
            "whisperCli": crate::services::asr::whisper_cli_path().is_some(),
        },
        "asrModelReady": crate::services::asr::find_ggml_model().is_some(),
        "asrModel": crate::services::asr::asr_model_label(),
        "asrGpu": crate::services::asr::whisper_cuda_ready(),
        "asrVadReady": crate::services::asr::find_vad_model().is_some(),
    }))
}
