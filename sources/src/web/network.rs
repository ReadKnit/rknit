//! The network operations `DefaultDownloader` uses: download a page's text,
//! download a file's bytes, and check whether a URL is a web page. An error
//! states whether a retry may help.

use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::CONTENT_TYPE;
use rknit_api::contract::{Error, ErrorCode, Result};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Returns the client every request goes through. It sends a user agent
/// that identifies it, which some sites require before they respond.
fn client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .user_agent(concat!("ReadKnit/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default()
    })
}

/// Returns the error code for a request that could not be sent or answered.
/// A timeout, a refused or lost connection, and a name that did not resolve
/// are transient. A malformed URL is not.
fn sending_error_code(error: &reqwest::Error) -> ErrorCode {
    if error.is_builder() {
        ErrorCode::Unspecified
    } else {
        ErrorCode::Transient
    }
}

/// Returns how long a `Retry-After` header asks to wait: a number of
/// seconds, or the time from now until a date
/// (`Wed, 21 Oct 2015 07:28:00 GMT`).
fn retry_after(header: &str) -> Option<Duration> {
    let header = header.trim();
    if let Ok(seconds) = header.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Duration::from_secs(seconds_of_http_date(header)?.saturating_sub(now)))
}

/// Returns an HTTP date as seconds since 1970-01-01 UTC.
fn seconds_of_http_date(date: &str) -> Option<u64> {
    let mut parts = date.split_once(", ")?.1.split(' ');
    let day: u64 = parts.next()?.parse().ok()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|name| Some(*name) == parts.clone().next())? as u64
        + 1;
    let year: u64 = parts.nth(1)?.parse().ok()?;
    let mut time = parts.next()?.split(':').map(|part| part.parse::<u64>().ok());
    let (hours, minutes, seconds) = (time.next()??, time.next()??, time.next()??);
    // Days since 1970-01-01, counting the year as starting in March.
    let (year, month) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    Some((days.checked_sub(719_468)?) * 86_400 + hours * 3_600 + minutes * 60 + seconds)
}

/// Sends `request` and returns the server's response when it is a success.
/// The error messages name the operation on `url`: `on_status` when the server
/// responds with a non-success status, `unanswered` when the request could not
/// be sent or answered.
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

/// Apply the same status and retry policy to direct requests and browser
/// navigations. A verification page can use 429 or even a successful status.
/// A normal 429 without a challenge marker still gets the usual backoff.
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

/// Returns the error for a download of `url` that stopped partway because
/// the connection failed. A retry may succeed.
fn cut_short(url: &str, error: reqwest::Error) -> Error {
    Error::with_details(
        format!("Error while reading response from {}: {}", url, error),
        ErrorCode::Transient,
    )
}

/// Returns the bytes at `url`.
pub fn download_url_content(url: &str) -> Result<Vec<u8>> {
    let mut response = send(client().get(url), url, "getting content of", "downloading content of")?;
    let mut content: Vec<u8> = vec![];
    response.copy_to(&mut content).map_err(|e| cut_short(url, e))?;
    Ok(content)
}

/// Returns the decoded page text and the final URL after redirects.
pub fn download_page(url: &str) -> Result<(String, String)> {
    let response = send(client().get(url), url, "getting content of", "downloading content of")?;
    let address = response.url().to_string();
    let html = response.text().map_err(|e| cut_short(url, e))?;
    Ok((html, address))
}

/// Check the same response we read. A separate HEAD can be rejected by
/// sites that serve GET, and costs an extra request for every chapter.
pub fn download_html(url: &str) -> Result<String> {
    let response = send(client().get(url), url, "getting content of", "downloading content of")?;
    if !is_html(&response) {
        return Err(Error::new(format!("{url} is not a web page")));
    }
    response.text().map_err(|e| cut_short(url, e))
}

/// Returns whether `url` is a web page, based on the content type its
/// server returns for a HEAD request, after following redirects.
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
        .is_some_and(|content_type| content_type.to_ascii_lowercase().contains("html"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            seconds_of_http_date("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(1_445_412_480)
        );
        assert_eq!(
            seconds_of_http_date("Thu, 29 Feb 2024 00:00:00 GMT"),
            Some(1_709_164_800)
        );
        // A date in the past requires no wait.
        assert_eq!(retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), Some(Duration::ZERO));
        assert_eq!(retry_after("soon"), None);
    }
}
