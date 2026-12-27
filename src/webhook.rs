use crate::config::Task;
use anyhow::{ensure, Context, Result};
use reqwest::{Client, Method, Request, StatusCode};
use std::net::Ipv6Addr;
use std::time::Duration;

pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("PrefixDDNS/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .build()?)
}

pub fn prefix(ip: Ipv6Addr) -> Ipv6Addr {
    Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64))
}

fn combine_ip(ip: Ipv6Addr, suffix: &str) -> Result<Ipv6Addr> {
    let suffix = suffix.parse::<Ipv6Addr>().context("Invalid IPv6 suffix")?;
    Ok(Ipv6Addr::from(
        u128::from(prefix(ip)) | (u128::from(suffix) & u64::MAX as u128),
    ))
}

fn method(task: &Task) -> Result<Method> {
    match task.webhook_method.to_ascii_uppercase().as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        _ => anyhow::bail!("Unsupported HTTP method"),
    }
}

fn render(text: &str, ip: Ipv6Addr, combined: Ipv6Addr, manual: bool) -> String {
    let mut rendered = text
        .replace("{{combined_ip}}", &combined.to_string())
        .replace("{{original_ip}}", &ip.to_string())
        .replace("{{prefix}}", &format!("{}/64", prefix(ip)));
    if manual {
        rendered = rendered.replace("{{input_ip}}", &ip.to_string());
    }
    rendered
}

pub fn validate(task: &Task) -> Result<()> {
    method(task)?;
    let ip = Ipv6Addr::LOCALHOST;
    let url = render(&task.webhook_url, ip, combine_ip(ip, &task.suffix)?, true);
    let url = reqwest::Url::parse(&url).context("Invalid webhook URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https") && url.has_host(),
        "Expected an HTTP(S) URL"
    );
    for (key, value) in &task.webhook_headers {
        reqwest::header::HeaderName::from_bytes(key.as_bytes())?;
        reqwest::header::HeaderValue::from_str(value)?;
    }
    Ok(())
}

pub fn request(
    client: &Client,
    task: &Task,
    ip: Ipv6Addr,
    manual: bool,
) -> Result<(Ipv6Addr, Request)> {
    let combined = combine_ip(ip, &task.suffix)?;
    let render = |text: &str| render(text, ip, combined, manual);
    let mut builder = client.request(method(task)?, render(&task.webhook_url));
    for (key, value) in &task.webhook_headers {
        builder = builder.header(key, value);
    }
    if let Some(body) = task.webhook_body.as_deref().filter(|s| !s.is_empty()) {
        builder = builder.body(render(body));
    }
    Ok((
        combined,
        builder.build().map_err(reqwest::Error::without_url)?,
    ))
}

#[derive(Debug)]
pub struct Failure {
    pub message: String,
    pub transient: bool,
}

pub async fn send(client: &Client, request: Request) -> Result<u16, Failure> {
    let response = client.execute(request).await.map_err(|e| Failure {
        transient: e.is_connect() || e.is_timeout() || e.is_request() && !e.is_redirect(),
        message: e.without_url().to_string(),
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(Failure {
            transient: status.is_server_error()
                || matches!(
                    status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
                ),
            message: format!("HTTP {}", status.as_u16()),
        });
    }
    Ok(status.as_u16())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn test_combine_ip_basic() {
        let prefix = Ipv6Addr::from_str("2001:db8:1:1::100").unwrap();
        let suffix = "::1";
        let combined = combine_ip(prefix, suffix).unwrap();
        assert_eq!(combined.to_string(), "2001:db8:1:1::1");
    }

    #[test]
    fn test_combine_ip_complex_suffix() {
        let prefix = Ipv6Addr::from_str("2001:db8:aaaa:bbbb::1").unwrap();
        let suffix = "::dead:beef";
        let combined = combine_ip(prefix, suffix).unwrap();
        assert_eq!(combined.to_string(), "2001:db8:aaaa:bbbb::dead:beef");
    }

    #[test]
    fn test_combine_ip_full_suffix() {
        let prefix = Ipv6Addr::from_str("2001:db8::1").unwrap();
        let suffix = "0:0:0:0:1:2:3:4";
        let combined = combine_ip(prefix, suffix).unwrap();
        assert_eq!(combined.to_string(), "2001:db8::1:2:3:4");
    }

    #[test]
    fn test_combine_ip_invalid_suffix() {
        let prefix = Ipv6Addr::from_str("2001:db8::1").unwrap();
        let suffix = "invalid";
        assert!(combine_ip(prefix, suffix).is_err());
    }
}
