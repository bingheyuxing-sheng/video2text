//! 每一页一块合集空间。
//!
//! 空间号由页面放在 `X-Space` 里，不写入 cookie。刷新会换一个新号，上一页的合集就不再出现。

use axum::extract::Request;
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;

use crate::util::random_hex;

pub const HEADER: &str = "x-space";

#[derive(Clone, Debug)]
pub struct SpaceId(pub String);

impl SpaceId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub fn valid_space_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn space_from_headers(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(HEADER)?.to_str().ok()?.trim();
    let id = value.to_ascii_lowercase();
    if valid_space_id(&id) {
        Some(id)
    } else {
        None
    }
}

pub async fn attach(request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let id = space_from_headers(&parts.headers).unwrap_or_else(|| random_hex(32));
    parts.extensions.insert(SpaceId(id));
    next.run(Request::from_parts(parts, body)).await
}

#[cfg(test)]
mod tests {
    use super::{space_from_headers, valid_space_id, HEADER};
    use axum::http::{HeaderMap, HeaderValue};

    #[test]
    fn space_header_must_be_64_hex_characters() {
        assert!(valid_space_id(&"ab".repeat(32)));
        assert!(!valid_space_id(&"ab".repeat(31)));
        assert!(!valid_space_id(&format!("{}g", "ab".repeat(31))));
        let mut headers = HeaderMap::new();
        headers.insert(HEADER, HeaderValue::from_str(&"CD".repeat(32)).unwrap());
        assert_eq!(
            space_from_headers(&headers).as_deref(),
            Some("cd".repeat(32).as_str())
        );
        headers.insert(HEADER, HeaderValue::from_static("nope"));
        assert!(space_from_headers(&headers).is_none());
    }
}
