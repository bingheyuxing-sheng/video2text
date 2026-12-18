//! 出站地址检查。
//! 用户提交的链接和模型地址不能把本机请求带到回环、内网或链路本地。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::Url;

use crate::config::Settings;
use crate::error::{AppError, AppResult};
use crate::urlnorm::{host_is, host_of};

const VIDEO_ROOTS: &[&str] = &["bilibili.com", "b23.tv", "douyin.com", "iesdouyin.com"];

pub fn ensure_video_page(raw: &str) -> AppResult<()> {
    reject_userinfo(raw)?;
    let host = host_of(raw).ok_or_else(|| AppError::InvalidInput("链接无效".into()))?;
    if VIDEO_ROOTS.iter().any(|root| host_is(&host, root)) {
        Ok(())
    } else {
        Err(AppError::InvalidInput("只接受哔哩哔哩或抖音的链接".into()))
    }
}

pub async fn ensure_public_http(raw: &str) -> AppResult<Url> {
    let raw = raw.to_string();
    tokio::task::spawn_blocking(move || ensure_public_http_blocking(&raw))
        .await
        .map_err(|_| AppError::Internal("地址检查失败".into()))?
}

pub async fn ensure_public_https(raw: &str) -> AppResult<Url> {
    let url = ensure_public_http(raw).await?;
    if url.scheme() != "https" {
        return Err(AppError::InvalidInput(
            "模型地址必须是公网 https。本机模型请写在服务器的 OPENAI_BASE_URL。".into(),
        ));
    }
    Ok(url)
}

pub fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error(blocked("跳转次数过多"));
        }
        let next = attempt.url().clone();
        if let Some(prev) = attempt.previous().last() {
            // 服务器自己配置的本机模型可以在同一主机上跳转，不能借机改去别的内网地址。
            if target_blocked(prev) {
                return if same_authority(prev, &next) {
                    attempt.follow()
                } else {
                    attempt.error(blocked("跳转目标不允许"))
                };
            }
        }
        if target_blocked(&next) {
            attempt.error(blocked("跳转目标不允许"))
        } else {
            attempt.follow()
        }
    })
}

/// 连接层 DNS 解析器：解析结果里只要出现本机/内网地址就拒绝连接，
/// 避免「校验时解析到公网、建连时重新解析到内网」的 DNS Rebinding。
pub struct SafeResolver {
    allow_hosts: Arc<Vec<String>>,
}

impl SafeResolver {
    /// 只放行公网地址。
    pub fn public_only() -> Self {
        Self {
            allow_hosts: Arc::new(Vec::new()),
        }
    }

    /// 允许服务端 `.env` 中配置的模型主机（可能是本机 Ollama），其余仍只放行公网。
    pub fn new(settings: &Settings) -> Self {
        let mut allow_hosts = Vec::new();
        if let Ok(url) = Url::parse(&settings.openai_base_url) {
            if let Some(host) = url.host_str() {
                let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
                if !host.is_empty() {
                    allow_hosts.push(host);
                }
            }
        }
        Self {
            allow_hosts: Arc::new(allow_hosts),
        }
    }

    fn host_allowed(&self, host: &str) -> bool {
        self.allow_hosts.iter().any(|item| item == host)
    }
}

impl Resolve for SafeResolver {
    fn resolve(&self, name: Name) -> Resolving {
        type BoxError = Box<dyn std::error::Error + Send + Sync>;
        let host = name.as_str().to_ascii_lowercase();
        let allowed = self.host_allowed(&host);
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|err| Box::new(err) as BoxError)?
                .collect();
            if !addresses_allowed(&addrs, allowed) {
                let err = std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "地址不能指向本机或内网",
                );
                return Err(Box::new(err) as BoxError);
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

fn addresses_allowed(addrs: &[SocketAddr], allowed: bool) -> bool {
    !addrs.is_empty() && (allowed || addrs.iter().all(|addr| !blocked_ip(addr.ip())))
}

/// 共享客户端使用的安全解析器。
pub fn safe_resolver(settings: &Settings) -> Arc<SafeResolver> {
    Arc::new(SafeResolver::new(settings))
}

/// 短链只沿着指定站点跳，遇到内网地址或别的域名就停。
pub async fn follow_platform(start: &str, roots: &[&str], user_agent: &str) -> AppResult<String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(Arc::new(SafeResolver::public_only()))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|err| AppError::Internal(err.to_string()))?;
    let mut current = Url::parse(start).map_err(|_| AppError::InvalidInput("链接无效".into()))?;
    for _ in 0..5 {
        ensure_hop(&current, roots).await?;
        let resp = client
            .get(current.as_str())
            .header("user-agent", user_agent)
            .send()
            .await?;
        let status = resp.status().as_u16();
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok(current.to_string());
        }
        let loc = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| AppError::ExternalService("短链没有跳转地址".into()))?;
        current = current
            .join(loc)
            .map_err(|_| AppError::ExternalService("短链跳转无效".into()))?;
    }
    Err(AppError::ExternalService("短链跳转次数过多".into()))
}

pub fn ensure_public_http_blocking(raw: &str) -> AppResult<Url> {
    let url = Url::parse(raw).map_err(|_| AppError::InvalidInput("链接无效".into()))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(AppError::InvalidInput("只接受 http 或 https 链接".into()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::InvalidInput("链接里不能带账号".into()));
    }
    let host = url
        .host_str()
        .ok_or_else(|| AppError::InvalidInput("链接没有主机名".into()))?;
    if name_blocked(host) {
        return Err(AppError::InvalidInput("地址不能指向本机或内网".into()));
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) => {
            if blocked_v4(ip) {
                return Err(AppError::InvalidInput("地址不能指向本机或内网".into()));
            }
            return Ok(url);
        }
        Some(url::Host::Ipv6(ip)) => {
            if blocked_v6(ip) {
                return Err(AppError::InvalidInput("地址不能指向本机或内网".into()));
            }
            return Ok(url);
        }
        _ => {}
    }
    let port = url.port_or_known_default().unwrap_or(80);
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|_| AppError::InvalidInput("地址无法解析".into()))?;
    let mut saw = false;
    for addr in addrs {
        saw = true;
        if blocked_ip(addr.ip()) {
            return Err(AppError::InvalidInput("地址不能指向本机或内网".into()));
        }
    }
    if !saw {
        return Err(AppError::InvalidInput("地址无法解析".into()));
    }
    Ok(url)
}

fn ensure_hop(
    url: &Url,
    roots: &[&str],
) -> impl std::future::Future<Output = AppResult<()>> + Send {
    let raw = url.to_string();
    let roots: Vec<String> = roots.iter().map(|root| (*root).to_string()).collect();
    async move {
        let host = host_of(&raw).ok_or_else(|| AppError::InvalidInput("链接无效".into()))?;
        if !roots.iter().any(|root| host_is(&host, root)) {
            return Err(AppError::InvalidInput("短链跳到了别的网站".into()));
        }
        ensure_public_http(&raw).await?;
        Ok(())
    }
}

fn reject_userinfo(raw: &str) -> AppResult<()> {
    let rest = raw.split_once("://").map(|(_, rest)| rest).unwrap_or(raw);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        Err(AppError::InvalidInput("链接里不能带账号".into()))
    } else {
        Ok(())
    }
}

fn target_blocked(url: &Url) -> bool {
    ensure_public_http_blocking(url.as_str()).is_err()
}

fn same_authority(left: &Url, right: &Url) -> bool {
    left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
}

fn blocked(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, message)
}

fn name_blocked(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return true;
    }
    if host.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    host.starts_with("0x") && host.len() > 2 && host[2..].chars().all(|c| c.is_ascii_hexdigit())
}

pub fn blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => blocked_v4(ip),
        IpAddr::V6(ip) => blocked_v6(ip),
    }
}

/// 目标是不是本机/内网地址。
/// 用来区分「本地模型」和「云端模型」：前者一次只能算一个，并发要给得更紧。
pub fn targets_local_host(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    match url.host() {
        Some(url::Host::Ipv4(ip)) => blocked_v4(ip),
        Some(url::Host::Ipv6(ip)) => blocked_v6(ip),
        Some(url::Host::Domain(host)) => {
            let host = host.trim_end_matches('.').to_ascii_lowercase();
            host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local")
        }
        None => false,
    }
}

fn blocked_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || a == 127
        || (a == 100 && (b & 0xc0) == 64)
        || (a == 169 && b == 254)
        || (a == 172 && (b & 0xf0) == 16)
        || (a == 192 && b == 168)
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b & 0xfe) == 18)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 224
}

fn blocked_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return blocked_v4(v4);
    }
    let seg = ip.segments();
    ip.is_loopback()
        || ip.is_unspecified()
        || (seg[0] & 0xfe00) == 0xfc00
        || (seg[0] & 0xffc0) == 0xfe80
        || (seg[0] == 0x2001 && seg[1] == 0x0db8)
        || (seg[0] & 0xff00) == 0xff00
}

#[cfg(test)]
mod tests {
    use super::{addresses_allowed, blocked_ip, ensure_public_http_blocking, ensure_video_page};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    #[test]
    fn resolver_rejects_any_private_address() {
        let public: SocketAddr = "1.1.1.1:443".parse().unwrap();
        let private: SocketAddr = "10.0.0.5:443".parse().unwrap();
        assert!(addresses_allowed(&[public], false));
        assert!(!addresses_allowed(&[public, private], false));
        assert!(!addresses_allowed(&[], false));
        // 服务端显式配置的本机模型主机才放行内网地址
        assert!(addresses_allowed(&[private], true));
    }

    #[test]
    fn private_and_loopback_addresses_are_blocked() {
        for raw in [
            "127.0.0.1",
            "10.126.126.1",
            "169.254.169.254",
            "192.168.0.1",
            "172.16.0.1",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "8.8.8.8",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            let blocked = raw != "8.8.8.8";
            assert_eq!(blocked_ip(ip), blocked, "{raw}");
        }
        assert!(blocked_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(blocked_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(blocked_ip("fd00::1".parse().unwrap()));
        assert!(!blocked_ip(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1))));
    }

    #[test]
    fn local_model_endpoints_are_recognized() {
        for raw in [
            "http://127.0.0.1:11434/v1/chat/completions",
            "http://localhost:11434/v1/chat/completions",
            "http://10.126.126.3:8000/v1/chat/completions",
            "http://192.168.1.5:1234/v1",
            "http://[::1]:8080/v1",
        ] {
            assert!(super::targets_local_host(raw), "{raw}");
        }
        for raw in [
            "https://api.openai.com/v1/chat/completions",
            "https://text.pollinations.ai/openai",
            "https://8.8.8.8/v1",
        ] {
            assert!(!super::targets_local_host(raw), "{raw}");
        }
    }

    #[tokio::test]
    async fn model_override_must_be_public_https() {
        assert!(super::ensure_public_https("http://1.1.1.1/v1")
            .await
            .is_err());
        assert!(super::ensure_public_https("https://127.0.0.1/v1")
            .await
            .is_err());
        assert!(super::ensure_public_https("https://10.126.126.1/v1")
            .await
            .is_err());
        assert!(super::ensure_public_https("https://1.1.1.1/v1")
            .await
            .is_ok());
    }

    #[test]
    fn public_http_rejects_local_targets() {
        assert!(ensure_public_http_blocking("http://127.0.0.1/").is_err());
        assert!(ensure_public_http_blocking("http://10.126.126.1/chat/completions").is_err());
        assert!(ensure_public_http_blocking("https://localhost/v1").is_err());
        assert!(ensure_public_http_blocking("http://2130706433/").is_err());
        assert!(ensure_public_http_blocking("file:///etc/passwd").is_err());
        assert!(ensure_public_http_blocking("https://user:pass@1.1.1.1/").is_err());
        assert!(ensure_public_http_blocking("https://1.1.1.1/v1").is_ok());
        assert!(ensure_public_http_blocking("http://8.8.8.8/").is_ok());
    }

    #[test]
    fn video_pages_must_be_real_platform_hosts() {
        assert!(ensure_video_page("https://www.bilibili.com/video/BV1xx411c7mD").is_ok());
        assert!(ensure_video_page("https://v.douyin.com/abc").is_ok());
        assert!(ensure_video_page("https://bilibili.com.evil.example/video/BV1xx411c7mD").is_err());
        assert!(ensure_video_page("https://user@www.bilibili.com/video/BV1xx411c7mD").is_err());
        assert!(ensure_video_page("https://example.com/").is_err());
    }
}
