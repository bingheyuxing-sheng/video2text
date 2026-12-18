//! 健康检查：保留旧字段中不敏感的部分，补充能力探测。
//! 不暴露模型接口地址等配置细节，避免公网探测部署环境。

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
    let settings = &state.settings;
    Json(json!({
        "ok": true,
        "model": settings.model,
        "freeFallback": settings.free_fallback,
        "db": db_ok,
        "serverTime": now_ts(),
        "tools": {
            "ytDlp": tool_exists("yt-dlp"),
            "ffmpeg": tool_exists("ffmpeg"),
            "ffprobe": tool_exists("ffprobe"),
            "whisperCli": crate::services::asr::whisper_cli_path(settings).is_some(),
        },
        "asrModelReady": crate::services::asr::find_ggml_model(settings).is_some(),
        "asrModel": crate::services::asr::asr_model_label(settings),
        "asrGpu": crate::services::asr::whisper_cuda_ready(settings),
        "asrVadReady": crate::services::asr::find_vad_model(settings).is_some(),
    }))
}
