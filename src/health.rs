use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use reqwest::header::HeaderMap;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;

use crate::config::parse_host_port;

/// Strict allowlist of non-sensitive HTTP response headers to surface.
const SAFE_HEADERS: [(&str, &str); 3] = [
    ("server", "Server"),
    ("x-powered-by", "X-Powered-By"),
    ("content-type", "Content-Type"),
];

/// Result of a local HTTP health probe against a tunneled endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResult {
    pub checked_at: DateTime<Utc>,
    pub url: String,
    pub reachable: bool,
    pub http_status: Option<u16>,
    pub status_text: Option<String>,
    pub latency_ms: u64,
    pub headers: BTreeMap<String, String>,
    pub error: Option<String>,
}

/// Perform a non-intrusive HTTP GET against `url`, measuring latency and
/// capturing only status code and non-sensitive allowlisted headers.
/// Response bodies, cookies, tokens, and redirect locations are never stored.
pub async fn check_health(url: &str, timeout: Duration) -> HealthResult {
    let checked_at = Utc::now();
    let safe_url = sanitize_url(url);
    let started = Instant::now();

    let client = match reqwest::Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(timeout)
        .user_agent("tetherctl-health/0.1")
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return HealthResult {
                checked_at,
                url: safe_url,
                reachable: false,
                http_status: None,
                status_text: None,
                latency_ms: started.elapsed().as_millis() as u64,
                headers: BTreeMap::new(),
                error: Some(sanitize_text(&format!("Error al inicializar cliente HTTP: {e}"))),
            };
        }
    };

    match client.get(url).send().await {
        Ok(resp) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            let status = resp.status();
            let headers = filter_safe_headers(resp.headers());
            // Drop `resp` intentionally without reading the body so no response
            // payload or secrets ever enter memory/logs/reports.
            drop(resp);

            HealthResult {
                checked_at,
                url: safe_url,
                reachable: true,
                http_status: Some(status.as_u16()),
                status_text: status.canonical_reason().map(ToString::to_string),
                latency_ms,
                headers,
                error: None,
            }
        }
        Err(e) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            HealthResult {
                checked_at,
                url: safe_url,
                reachable: false,
                http_status: None,
                status_text: None,
                latency_ms,
                headers: BTreeMap::new(),
                error: Some(sanitize_text(&e.to_string())),
            }
        }
    }
}

/// Probe a local TCP bind (`host:port`) to detect zombie tunnels.
pub async fn check_tcp_port(bind: &str, timeout: Duration) -> Result<(), String> {
    let (host, port) = parse_host_port(bind).map_err(|e| sanitize_text(&e.to_string()))?;
    let connect_host = if host == "0.0.0.0" {
        "127.0.0.1".to_string()
    } else if host == "::" {
        "::1".to_string()
    } else {
        host
    };
    let target = if connect_host.contains(':') {
        format!("[{connect_host}]:{port}")
    } else {
        format!("{connect_host}:{port}")
    };

    match tokio::time::timeout(timeout, TcpStream::connect(&target)).await {
        Ok(Ok(_stream)) => Ok(()),
        Ok(Err(e)) => Err(sanitize_text(&format!("Fallo TCP hacia {target}: {e}"))),
        Err(_) => Err(format!("Timeout TCP ({}s) hacia {target}", timeout.as_secs())),
    }
}

/// Extract only allowlisted, non-sensitive HTTP headers (`Server`, `X-Powered-By`, `Content-Type`).
pub fn filter_safe_headers(raw: &HeaderMap) -> BTreeMap<String, String> {
    let mut filtered = BTreeMap::new();
    for (name, val) in raw.iter() {
        let lower = name.as_str().to_ascii_lowercase();
        let Some((_, display_name)) = SAFE_HEADERS.iter().find(|(k, _)| *k == lower) else {
            continue;
        };
        if let Ok(text) = val.to_str() {
            let sanitized = sanitize_text(text.trim());
            if !sanitized.is_empty() {
                filtered.insert((*display_name).to_string(), sanitized);
            }
        }
    }
    filtered
}

/// Strip userinfo (`user:pass@`) and query parameters from URLs before logging/reporting.
pub fn sanitize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_query = trimmed.split('#').next().unwrap_or(trimmed);
    let without_query = without_query.split('?').next().unwrap_or(without_query);

    if let Some((scheme, rest)) = without_query.split_once("://")
        && let Some((authority, path)) = rest.split_once('/')
    {
        let clean_auth = authority
            .rsplit_once('@')
            .map(|(_, host)| host)
            .unwrap_or(authority);
        return format!("{scheme}://{clean_auth}/{path}");
    } else if let Some((scheme, rest)) = without_query.split_once("://") {
        let clean_auth = rest.rsplit_once('@').map(|(_, host)| host).unwrap_or(rest);
        return format!("{scheme}://{clean_auth}");
    }

    sanitize_text(without_query)
}

/// Redact tokens, cookies, credentials, and private key blocks from arbitrary diagnostic text.
pub fn sanitize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.contains("PRIVATE KEY-----") {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str("[REDACTED_KEY_MATERIAL]");
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&redact_line(line));
    }
    out
}

/// Strip real ANSI CSI escapes (`\x1b[...`) and orphaned SGR codes (`[0m`, `[32m`) from text.
pub fn strip_ansi_sequences(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut last = 0;
    let mut i = 0;

    while i < len {
        if bytes[i] == 0x1B && i + 1 < len && bytes[i + 1] == b'[' {
            out.push_str(&input[last..i]);
            let mut j = i + 2;
            while j < len && (0x20..=0x3F).contains(&bytes[j]) {
                j += 1;
            }
            if j < len && (0x40..=0x7E).contains(&bytes[j]) {
                j += 1;
            }
            i = j;
            last = i;
            continue;
        }
        if bytes[i] == b'[' {
            let mut j = i + 1;
            let mut has_digit = false;
            while j < len && j - (i + 1) < 12 && (bytes[j].is_ascii_digit() || bytes[j] == b';') {
                if bytes[j].is_ascii_digit() {
                    has_digit = true;
                }
                j += 1;
            }
            if has_digit && j < len && bytes[j] == b'm' {
                out.push_str(&input[last..i]);
                i = j + 1;
                last = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&input[last..]);
    out
}

fn redact_line(line: &str) -> String {
    let mut result = strip_ansi_sequences(line);

    // Redact Bearer tokens (`Bearer <token>`).
    result = redact_after_keyword(&result, "bearer ");
    result = redact_after_keyword(&result, "authorization:");
    result = redact_after_keyword(&result, "set-cookie:");
    result = redact_after_keyword(&result, "cookie:");

    // Redact `key=value` sensitive pairs.
    for key in [
        "password=",
        "passwd=",
        "token=",
        "secret=",
        "api_key=",
        "apikey=",
        "tether_vultr_api_key=",
        "tether_duckdns_token=",
    ] {
        result = redact_kv_pair(&result, key);
    }

    // Redact basic URL credentials (`scheme://user:pass@host`).
    for scheme in ["http://", "https://", "ssh://"] {
        if let Some(pos) = result.to_ascii_lowercase().find(scheme) {
            let after_scheme = pos + scheme.len();
            if let Some(at_rel) = result[after_scheme..].find('@') {
                let slash_rel = result[after_scheme..]
                    .find('/')
                    .unwrap_or(usize::MAX);
                if at_rel < slash_rel {
                    result.replace_range(after_scheme..after_scheme + at_rel, "[REDACTED]");
                }
            }
        }
    }

    result
}

fn redact_after_keyword(input: &str, keyword_lower: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let Some(idx) = lower.find(keyword_lower) else {
        return input.to_string();
    };
    let start = idx + keyword_lower.len();
    let mut out = String::with_capacity(input.len());
    out.push_str(&input[..start]);
    out.push_str("[REDACTED]");
    out
}

fn redact_kv_pair(input: &str, key_lower: &str) -> String {
    let mut current = input.to_string();
    let mut search_from = 0;
    loop {
        let lower = current.to_ascii_lowercase();
        let Some(rel_idx) = lower[search_from..].find(key_lower) else {
            break;
        };
        let val_start = search_from + rel_idx + key_lower.len();
        let val_end = current[val_start..]
            .find(|c: char| c.is_whitespace() || c == '&' || c == ';' || c == '"' || c == '\'')
            .map(|offset| val_start + offset)
            .unwrap_or(current.len());
        current.replace_range(val_start..val_end, "[REDACTED]");
        search_from = val_start + "[REDACTED]".len();
        if search_from >= current.len() {
            break;
        }
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn filter_safe_headers_strips_cookies_and_auth() {
        let mut map = HeaderMap::new();
        map.insert(
            HeaderName::from_static("server"),
            HeaderValue::from_static("nginx/1.24.0"),
        );
        map.insert(
            HeaderName::from_static("x-powered-by"),
            HeaderValue::from_static("PHP/8.2"),
        );
        map.insert(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static("text/html; charset=UTF-8"),
        );
        map.insert(
            HeaderName::from_static("set-cookie"),
            HeaderValue::from_static("PHPSESSID=supersecret; HttpOnly"),
        );
        map.insert(
            HeaderName::from_static("authorization"),
            HeaderValue::from_static("Bearer topsecret123"),
        );
        map.insert(
            HeaderName::from_static("x-api-token"),
            HeaderValue::from_static("tok_abc"),
        );

        let safe = filter_safe_headers(&map);
        assert_eq!(safe.len(), 3);
        assert_eq!(safe.get("Server").unwrap(), "nginx/1.24.0");
        assert_eq!(safe.get("X-Powered-By").unwrap(), "PHP/8.2");
        assert_eq!(safe.get("Content-Type").unwrap(), "text/html; charset=UTF-8");
        assert!(!safe.contains_key("Set-Cookie"));
        assert!(!safe.contains_key("Authorization"));
    }

    #[test]
    fn sanitize_text_and_url_redact_secrets() {
        let raw = "Authorization: Bearer my-jwt-token\nSet-Cookie: sid=xyz\npassword=hunter2 token=abc123";
        let clean = sanitize_text(raw);
        assert!(!clean.contains("my-jwt-token"));
        assert!(!clean.contains("sid=xyz"));
        assert!(!clean.contains("hunter2"));
        assert!(!clean.contains("abc123"));

        let url = sanitize_url("http://user:pass123@127.0.0.1:8080/login.php?token=secret#frag");
        assert_eq!(url, "http://127.0.0.1:8080/login.php");
    }

    #[test]
    fn sanitize_text_strips_ansi_and_mangled_sgr_codes() {
        let raw_ansi = "\x1b[2m2026-12-18T14:20:58Z\x1b[0m \x1b[32m INFO\x1b[0m OK";
        assert_eq!(sanitize_text(raw_ansi), "2026-12-18T14:20:58Z  INFO OK");

        let mangled = "[2m2026-12-18T14:20:58Z[0m [32m INFO[0m [3mprofile[0m[2m=[0mguajira-local [OK] [1] [14:20:58]";
        assert_eq!(
            sanitize_text(mangled),
            "2026-12-18T14:20:58Z  INFO profile=guajira-local [OK] [1] [14:20:58]"
        );
    }

    #[tokio::test]
    async fn check_health_reads_status_and_safe_headers_without_secrets() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\n\
                            Server: Apache/2.4.58\r\n\
                            X-Powered-By: PHP/8.3\r\n\
                            Content-Type: text/html\r\n\
                            Set-Cookie: SESSIONID=verysecretcookie\r\n\
                            Content-Length: 17\r\n\
                            Connection: close\r\n\r\n\
                            SECRET_BODY_TOKEN";
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        let url = format!("http://{addr}/login.php");
        let res = check_health(&url, Duration::from_secs(5)).await;
        assert!(res.reachable);
        assert_eq!(res.http_status, Some(200));
        assert_eq!(res.headers.get("Server").unwrap(), "Apache/2.4.58");
        assert_eq!(res.headers.get("X-Powered-By").unwrap(), "PHP/8.3");
        assert_eq!(res.headers.get("Content-Type").unwrap(), "text/html");
        assert!(!res.headers.values().any(|v| v.contains("verysecretcookie")));
    }

    #[tokio::test]
    async fn check_health_reports_connection_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let url = format!("http://{addr}/");
        let res = check_health(&url, Duration::from_secs(2)).await;
        assert!(!res.reachable);
        assert!(res.http_status.is_none());
        assert!(res.error.is_some());
    }
}
