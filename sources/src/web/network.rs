use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::CONTENT_TYPE;
use rknit_api::contract::{Error, ErrorCode, Result};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .user_agent(concat!("ReadKnit/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default()
    })
}

fn sending_error_code(error: &reqwest::Error) -> ErrorCode {
    if error.is_builder() {
        ErrorCode::Unspecified
    } else {
        ErrorCode::Transient
    }
}

fn retry_after(header: &str) -> Option<Duration> {
    let header = header.trim();
    if let Ok(seconds) = header.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = httpdate::parse_http_date(header).ok()?;
    Some(at.duration_since(SystemTime::now()).unwrap_or_default())
}

fn send(request: RequestBuilder, url: &str, on_status: &str, unanswered: &str) -> Result<Response> {
    let response = request.send().map_err(|e| {
        Error::with_details(
            format!("Error while {} {}: {}", unanswered, url, e),
            sending_error_code(&e),
        )
    })?;
    check_http_response(response.status().as_u16(), on_status, url, |name| {
        response.headers().get(name)?.to_str().ok()
    })?;
    Ok(response)
}

pub fn check_http_response<'a>(
    status: u16,
    operation: &str,
    url: &str,
    header: impl Fn(&str) -> Option<&'a str>,
) -> Result<()> {
    let challenge = ["cf-mitigated", "x-vercel-mitigated"]
        .iter()
        .any(|name| header(name).is_some_and(|v| v.trim().eq_ignore_ascii_case("challenge")));
    if (200..300).contains(&status) && !challenge {
        return Ok(());
    }
    let mut error = Error::of_http_status(
        format!("HTTP {status} while {operation} {url}"),
        status,
        header("retry-after").and_then(retry_after),
    );
    if challenge {
        error.code = ErrorCode::Unspecified;
        error.refused = true;
        error.cause.push_str(
            ". This site requires browser verification. Open the page in Chrome and use the ReadKnit extension after verification.",
        );
    }
    Err(error)
}

fn cut_short(url: &str, error: reqwest::Error) -> Error {
    Error::with_details(
        format!("Error while reading response from {}: {}", url, error),
        ErrorCode::Transient,
    )
}

pub fn download_url_content(url: &str) -> Result<Vec<u8>> {
    let mut response = send(client().get(url), url, "getting content of", "downloading content of")?;
    let mut content: Vec<u8> = vec![];
    response.copy_to(&mut content).map_err(|e| cut_short(url, e))?;
    Ok(content)
}

pub fn download_page(url: &str) -> Result<(String, String)> {
    let response = send(client().get(url), url, "getting content of", "downloading content of")?;
    let address = response.url().to_string();
    let html = response.text().map_err(|e| cut_short(url, e))?;
    Ok((html, address))
}

pub fn download_chapter(url: &str) -> Result<(String, String)> {
    let response = send(client().get(url), url, "getting content of", "downloading content of")?;
    if !is_html(&response) {
        return Err(Error::new(format!("{url} is not a web page")));
    }
    let address = response.url().to_string();
    response
        .text()
        .map(|html| (html, address))
        .map_err(|e| cut_short(url, e))
}

pub fn is_html_url(url: &str) -> Result<bool> {
    let asked = "checking the content type of";
    let response = send(client().head(url), url, asked, asked)?;
    Ok(is_html(&response))
}

fn is_html(response: &Response) -> bool {
    response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|content_type| content_type.to_str().ok())
        .is_some_and(html_type)
}

fn html_type(value: &str) -> bool {
    let media = value.split(';').next().unwrap_or_default().trim();
    media.eq_ignore_ascii_case("text/html") || media.eq_ignore_ascii_case("application/xhtml+xml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_html_media_types_are_chapters() {
        assert!(html_type("TEXT/HTML; charset=utf-8"));
        assert!(html_type("application/xhtml+xml ; charset=UTF-8"));
        assert!(!html_type("text/plain; name=html"));
        assert!(!html_type("application/html-fragment"));
    }

    #[test]
    fn verification_is_not_retried_or_mistaken_for_an_article() {
        for (status, marker) in [
            (403, "cf-mitigated"),
            (429, "x-vercel-mitigated"),
            (200, "cf-mitigated"),
        ] {
            let error = check_http_response(status, "reading", "https://example.com", |name| {
                (name == marker).then_some("challenge")
            })
            .unwrap_err();
            assert!(error.cause.contains("browser verification"));
            assert!(error.refused);
            assert!(!error.is_transient());
        }
        let limited = check_http_response(429, "reading", "https://example.com", |name| {
            (name == "retry-after").then_some("7")
        })
        .unwrap_err();
        assert!(limited.is_transient());
        assert_eq!(limited.retry_after, Some(Duration::from_secs(7)));
        assert!(!limited.cause.contains("verification"));
    }

    #[test]
    fn a_retry_after_is_a_number_of_seconds_or_a_date() {
        assert_eq!(retry_after("120"), Some(Duration::from_secs(120)));
        let future = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(120));
        let delay = retry_after(&future).unwrap();
        assert!(delay > Duration::from_secs(115) && delay <= Duration::from_secs(120));
        assert_eq!(retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), Some(Duration::ZERO));
        assert_eq!(retry_after("soon"), None);
        assert_eq!(retry_after("Wed, 31 Feb 2024 10:00:00 GMT"), None);
        assert_eq!(retry_after("Sat, 01 Jan 0000 00:00:00 GMT"), None);
    }
}
