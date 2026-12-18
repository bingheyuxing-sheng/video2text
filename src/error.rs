//! 统一错误类型与 HTTP 映射。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    /// 输入不合法（URL、参数等）
    #[error("输入错误: {0}")]
    InvalidInput(String),
    /// 平台不支持
    #[error("不支持的平台: {0}")]
    UnsupportedPlatform(String),
    /// 资源不存在
    #[error("未找到: {0}")]
    NotFound(String),
    /// 外部服务失败
    #[error("外部服务错误: {0}")]
    ExternalService(String),
    /// 本地工具执行失败
    #[error("工具执行失败: {0}")]
    ToolExecution(String),
    /// 数据库错误
    #[error("数据库错误: {0}")]
    Database(#[from] sqlx::Error),
    /// 模型输出不可用
    #[error("模型错误: {0}")]
    Model(String),
    /// LLM 调用失败
    #[error("LLM 调用失败: {0}")]
    Llm(String),
    /// 超时
    #[error("超时: {0}")]
    Timeout(String),
    /// 其他内部错误
    #[error("内部错误: {0}")]
    Internal(String),
}

impl AppError {
    /// 面向用户的事件消息：去掉内部错误类别前缀，贴近 Python 异常文本。
    /// 数据库/内部错误不把底层细节暴露给客户端。
    pub fn user_message(&self) -> String {
        match self {
            AppError::InvalidInput(m)
            | AppError::UnsupportedPlatform(m)
            | AppError::NotFound(m)
            | AppError::ExternalService(m)
            | AppError::ToolExecution(m)
            | AppError::Model(m)
            | AppError::Llm(m)
            | AppError::Timeout(m) => m.clone(),
            AppError::Database(_) => "本地缓存读写异常".into(),
            AppError::Internal(_) => "服务内部错误，请稍后重试".into(),
        }
    }

    /// 仅用于服务端日志的完整错误描述。
    pub fn log_message(&self) -> String {
        self.to_string()
    }

    pub fn status(&self) -> StatusCode {
        match self {
            AppError::InvalidInput(_) => StatusCode::BAD_REQUEST,
            AppError::UnsupportedPlatform(_) => StatusCode::BAD_REQUEST,
            AppError::NotFound(_) => StatusCode::NOT_FOUND,
            AppError::ExternalService(_) => StatusCode::BAD_GATEWAY,
            AppError::ToolExecution(_) => StatusCode::SERVICE_UNAVAILABLE,
            AppError::Database(_) => StatusCode::INTERNAL_SERVER_ERROR,
            AppError::Model(_) => StatusCode::BAD_GATEWAY,
            AppError::Llm(_) => StatusCode::BAD_GATEWAY,
            AppError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
            AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if matches!(self, AppError::Database(_) | AppError::Internal(_)) {
            tracing::error!(error = %self.log_message(), "请求处理失败");
        }
        let mut response =
            (self.status(), Json(json!({ "error": self.user_message() }))).into_response();
        response.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
        response
    }
}

impl From<reqwest::Error> for AppError {
    fn from(value: reqwest::Error) -> Self {
        if value.is_timeout() {
            AppError::Timeout(value.to_string())
        } else {
            AppError::ExternalService(value.to_string())
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(value: std::io::Error) -> Self {
        AppError::Internal(value.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_and_database_errors_do_not_leak_details() {
        let internal = AppError::Internal("/secret/path failed".into());
        assert_eq!(internal.user_message(), "服务内部错误，请稍后重试");
        assert!(!internal.user_message().contains("/secret"));

        let db = AppError::Database(sqlx::Error::RowNotFound);
        assert_eq!(db.user_message(), "本地缓存读写异常");
        assert!(!db.log_message().is_empty());
    }
}
