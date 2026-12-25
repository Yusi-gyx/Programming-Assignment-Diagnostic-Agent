//! Web 本地安全防线（B-09）：
//! - 启动时从系统熵源生成 128-bit CSRF Token（通过 HTML `<meta>` 注入，非 GET 请求强制校验 `X-PADA-Token`）
//! - 校验 `Host`、`Origin` / `Sec-Fetch-Site`、`Content-Type: application/json`，防御跨站请求伪造与 DNS 重绑定
//! - 修改模型 Profile 的 endpoint 指向不同主机时，拒绝静默继承旧 `api_key`，防止凭据外泄

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

/// 生成 32 位十六进制（128-bit）不可预测 CSRF 令牌。
pub fn generate_csrf_token() -> String {
    let mut bytes = [0u8; 16];
    let filled = std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_ok();
    if !filled {
        let mut hasher = Sha256::new();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        hasher.update(nanos.to_le_bytes());
        hasher.update(std::process::id().to_le_bytes());
        hasher.update((&bytes as *const [u8; 16] as usize).to_le_bytes());
        let digest = hasher.finalize();
        bytes.copy_from_slice(&digest[..16]);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 常量时间字节比较，避免时序侧信道泄露 CSRF Token。
pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let a = left.as_bytes();
    let b = right.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 校验 `Host` 请求头，防御 DNS Rebinding 攻击。
pub fn validate_host(
    headers: &HashMap<String, String>,
    bound_addr: SocketAddr,
    allow_remote: bool,
) -> std::result::Result<(), &'static str> {
    if allow_remote {
        return Ok(());
    }
    let Some(raw_host) = headers.get("host") else {
        return Err("缺少 Host 请求头");
    };
    let host = extract_host_without_port(raw_host.trim());
    let bound_ip = bound_addr.ip().to_string();
    let allowed = host.eq_ignore_ascii_case("localhost")
        || host == "127.0.0.1"
        || host == "::1"
        || host == bound_ip;
    if allowed {
        Ok(())
    } else {
        Err("拒绝来自非本机 Host 的请求（防止 DNS 重绑定）")
    }
}

/// 校验写操作请求（POST / PUT / PATCH / DELETE）的 CSRF 与 Origin / Content-Type 安全约束。
pub fn validate_mutation_request(
    headers: &HashMap<String, String>,
    expected_token: &str,
    bound_addr: SocketAddr,
    allow_remote: bool,
    has_body: bool,
) -> std::result::Result<(), &'static str> {
    validate_host(headers, bound_addr, allow_remote)?;

    if let Some(site) = headers.get("sec-fetch-site") {
        let lower = site.trim().to_ascii_lowercase();
        if !matches!(lower.as_str(), "same-origin" | "none") {
            return Err("拒绝跨站请求（Sec-Fetch-Site 校验失败）");
        }
    }

    if let Some(origin) = headers.get("origin") {
        let origin_host = extract_origin_host(origin.trim()).unwrap_or_default();
        let bound_ip = bound_addr.ip().to_string();
        let origin_ok = allow_remote
            || origin_host.eq_ignore_ascii_case("localhost")
            || origin_host == "127.0.0.1"
            || origin_host == "::1"
            || origin_host == bound_ip;
        if !origin_ok {
            return Err("拒绝来自外部 Origin 的跨站写入请求");
        }
    }

    let Some(token) = headers.get("x-pada-token") else {
        return Err("缺少 CSRF 安全令牌（X-PADA-Token）");
    };
    if !constant_time_eq(token.trim(), expected_token) {
        return Err("CSRF 安全令牌无效（X-PADA-Token 不匹配）");
    }

    if has_body {
        let content_type = headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !content_type.starts_with("application/json") {
            return Err("写操作请求的 Content-Type 必须为 application/json");
        }
    }

    Ok(())
}

/// 判断两个 API endpoint 的 `(scheme, host, port)` 是否发生变化。
///
/// 当用户在 Web 端修改 Profile endpoint 到不同主机时，禁止静默沿用旧 API Key，
/// 防止将私钥误发给未知第三方端点。
pub fn endpoint_origin_changed(old_endpoint: &str, new_endpoint: &str) -> bool {
    parse_url_origin(old_endpoint) != parse_url_origin(new_endpoint)
}

fn parse_url_origin(url: &str) -> (String, String, Option<u16>) {
    let trimmed = url.trim();
    let (scheme, rest) = trimmed
        .split_once("://")
        .map(|(s, r)| (s.to_ascii_lowercase(), r))
        .unwrap_or_else(|| (String::new(), trimmed));
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    if let Some(bracketed) = host_port.strip_prefix('[')
        && let Some((host, tail)) = bracketed.split_once(']')
    {
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .or_else(|| default_port(&scheme));
        return (scheme, host.to_ascii_lowercase(), port);
    }
    if let Some((host, port_str)) = host_port.rsplit_once(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (scheme, host.to_ascii_lowercase(), Some(port));
    }
    let port = default_port(&scheme);
    (scheme, host_port.to_ascii_lowercase(), port)
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

fn extract_origin_host(origin: &str) -> Option<String> {
    let (_, rest) = origin.split_once("://")?;
    let authority = rest.split('/').next()?;
    Some(extract_host_without_port(authority).to_owned())
}

fn extract_host_without_port(authority: &str) -> &str {
    if let Some(bracketed) = authority.strip_prefix('[') {
        return bracketed.split(']').next().unwrap_or(authority);
    }
    authority.split(':').next().unwrap_or(authority)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_random_128_bit_hex_tokens() {
        let a = generate_csrf_token();
        let b = generate_csrf_token();
        assert_eq!(a.len(), 32);
        assert_eq!(b.len(), 32);
        assert_ne!(a, b);
        assert!(constant_time_eq(&a, &a));
        assert!(!constant_time_eq(&a, &b));
    }

    #[test]
    fn mutation_validation_blocks_missing_token_and_foreign_origin() {
        let addr: SocketAddr = "127.0.0.1:7878".parse().unwrap();
        let mut headers = HashMap::new();
        headers.insert("host".into(), "127.0.0.1:7878".into());
        headers.insert("content-type".into(), "application/json".into());

        assert!(validate_mutation_request(&headers, "secret", addr, false, true).is_err());

        headers.insert("x-pada-token".into(), "secret".into());
        assert!(validate_mutation_request(&headers, "secret", addr, false, true).is_ok());

        headers.insert("origin".into(), "https://evil.example".into());
        assert!(validate_mutation_request(&headers, "secret", addr, false, true).is_err());

        headers.insert("origin".into(), "http://localhost:7878".into());
        headers.insert("sec-fetch-site".into(), "cross-site".into());
        assert!(validate_mutation_request(&headers, "secret", addr, false, true).is_err());

        headers.insert("sec-fetch-site".into(), "same-origin".into());
        assert!(validate_mutation_request(&headers, "secret", addr, false, true).is_ok());
    }

    #[test]
    fn detects_endpoint_origin_change_for_api_key_safety() {
        assert!(!endpoint_origin_changed(
            "https://api.deepseek.com/v1",
            "https://api.deepseek.com/v1/chat/completions"
        ));
        assert!(endpoint_origin_changed(
            "https://api.deepseek.com/v1",
            "https://evil.example/v1"
        ));
        assert!(endpoint_origin_changed(
            "http://127.0.0.1:11434/v1",
            "http://127.0.0.1:8000/v1"
        ));
    }
}
