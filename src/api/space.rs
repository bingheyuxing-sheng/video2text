//! 每台浏览器一块合集空间。
//!
//! 空间号只放在 HttpOnly cookie 里，页面脚本读不到，请求里也不会把别人的合集列出来。

use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;

use crate::util::random_hex;

pub const COOKIE: &str = "v2t_space";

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
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let (name, value) = part.trim().split_once('=')?;
        if name.trim() != COOKIE {
            continue;
        }
        let decoded = percent_encoding::percent_decode_str(value.trim())
            .decode_utf8()
            .ok()?;
        let id = decoded.to_ascii_lowercase();
        if valid_space_id(&id) {
            return Some(id);
        }
    }
    None
}

pub async fn attach(request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let existing = space_from_headers(&parts.headers);
    let fresh = existing.is_none();
    let id = existing.unwrap_or_else(|| random_hex(32));
    parts.extensions.insert(SpaceId(id.clone()));
    let mut response = next.run(Request::from_parts(parts, body)).await;
    if fresh {
        if let Ok(value) = HeaderValue::from_str(&space_cookie(&id)) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

fn space_cookie(id: &str) -> String {
    format!("{COOKIE}={id}; HttpOnly; SameSite=Lax; Path=/; Max-Age=31536000")
}

#[cfg(test)]
mod tests {
    use super::{space_from_headers, valid_space_id};
    use axum::http::{header, HeaderMap, HeaderValue};

    #[test]
    fn space_cookie_must_be_64_hex_characters() {
        assert!(valid_space_id(&"ab".repeat(32)));
        assert!(!valid_space_id(&"ab".repeat(31)));
        assert!(!valid_space_id(&format!("{}g", "ab".repeat(31))));
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("v2t_space={}", "CD".repeat(32))).unwrap(),
        );
        assert_eq!(
            space_from_headers(&headers).as_deref(),
            Some("cd".repeat(32).as_str())
        );
        headers.insert(header::COOKIE, HeaderValue::from_static("v2t_space=nope"));
        assert!(space_from_headers(&headers).is_none());
    }
}
