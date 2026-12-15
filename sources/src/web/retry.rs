//! Retry and rate-limit policy for transient download failures, honoring
//! `Retry-After` delays and stopping requests after repeated site refusals.

use super::{Courtesy, Downloader};
use rknit_api::contract::{Error, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

/// Retry configuration for transient download failures.
///
/// Each download is attempted up to `attempts` times using exponential backoff
/// starting at `first_wait` and doubling on each retry. When a server responds
/// with `Retry-After`, all downloads to that site pause for the requested
/// duration unless it exceeds `longest_wait` (in which case the download fails
/// immediately without retrying). After `refusals` consecutive refused
/// downloads (HTTP 403, or HTTP 429 still failing after retries), `Retrying`
/// stops sending further download requests to that site—remaining downloads
/// fail immediately with `ErrorCode::Unspecified` (skipped requested pages are
/// recorded in `document.missing`, while skipped images and linked pages
/// require a refetch; post-fetch reservation checks run outside `Retrying`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Retries {
    pub attempts: u32,
    pub first_wait: Duration,
    pub longest_wait: Duration,
    pub refusals: u32,
}

impl Default for Retries {
    fn default() -> Retries {
        Retries {
            attempts: 3,
            first_wait: Duration::from_millis(500),
            longest_wait: Duration::from_secs(60),
            refusals: 5,
        }
    }
}

/// Waits `wait` before continuing.
#[cfg(not(target_arch = "wasm32"))]
fn pause(wait: Duration) {
    std::thread::sleep(wait);
}

/// Waits `wait` before continuing. A browser has no sleep, so this waits on
/// an atomic that nothing changes. A worker may do that where
/// `SharedArrayBuffer` exists (a cross-origin isolated page, or an
/// extension's page that is).
#[cfg(target_arch = "wasm32")]
fn pause(wait: Duration) {
    let cell = js_sys::Int32Array::new(&js_sys::SharedArrayBuffer::new(4));
    let _ = js_sys::Atomics::wait_with_timeout(&cell, 0, 0, wait.as_millis() as f64);
}

/// Per-origin retry and refusal state tracked during a fetch.
#[derive(Default)]
struct Site {
    /// Consecutive download refusals from this origin.
    refused: u32,
    /// Earliest time this origin may be requested again (on platforms with `Instant`).
    #[cfg(not(target_arch = "wasm32"))]
    asked_again_at: Option<std::time::Instant>,
}

/// Extracts the origin string of `url` for per-site tracking and `hold` calls.
fn site_of(url: &str) -> String {
    Url::parse(url)
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_default()
}

/// Downloader wrapper that retries transient failures for a single fetch.
pub(crate) struct Retrying {
    pub(crate) inner: Arc<dyn Downloader>,
    pub(crate) retries: Retries,
    sites: Mutex<HashMap<String, Site>>,
}

impl Retrying {
    pub(crate) fn new(inner: Arc<dyn Downloader>, retries: Retries) -> Retrying {
        Retrying {
            inner,
            retries,
            sites: Mutex::new(HashMap::new()),
        }
    }

    fn site<T>(&self, site: &str, of: impl FnOnce(&mut Site) -> T) -> T {
        let mut sites = self.sites.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        of(sites.entry(site.to_string()).or_default())
    }

    /// Sleeps until `site`'s active backoff window expires. On WebAssembly,
    /// requests run sequentially so any backoff has already elapsed.
    fn wait_for(&self, _site: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(at) = self.site(_site, |site| site.asked_again_at) {
            pause(at.saturating_duration_since(std::time::Instant::now()));
        }
    }

    /// Pauses requests to `site` for `wait`, blocking worker threads and
    /// notifying the underlying downloader to delay queued prefetches.
    fn hold(&self, _site: &str, wait: Duration) {
        #[cfg(not(target_arch = "wasm32"))]
        self.site(_site, |site| {
            site.asked_again_at = Some(std::time::Instant::now() + wait)
        });
        self.inner.hold(_site, Some(wait));
    }

    /// Executes `call` against `url`'s origin with backoff and retry handling.
    /// When `downloads` is `false` (for example, `is_html_url` checks that may
    /// not hit the network), a successful check does not reset the consecutive
    /// refusal streak.
    fn attempt<T>(&self, url: &str, downloads: bool, call: impl Fn() -> Result<T>) -> Result<T> {
        let heeds = self.inner.courtesy().refusals;
        let site = site_of(url);
        if heeds && self.site(&site, |site| site.refused) >= self.retries.refusals {
            return Err(Error::new(format!(
                "{} refused {} downloads in a row, so no more downloads will be requested from it in this fetch: {} was skipped",
                site, self.retries.refusals, url
            )));
        }
        let mut wait = self.retries.first_wait;
        let mut attempt = 1;
        let result = loop {
            if heeds {
                self.wait_for(&site);
            }
            let error = match call() {
                Err(error) if error.is_transient() && attempt < self.retries.attempts => error,
                result => break result,
            };
            let mut waited = wait;
            if let Some(asked) = error.retry_after.filter(|_| heeds) {
                if asked > self.retries.longest_wait {
                    break Err(error);
                }
                waited = waited.max(asked);
                self.hold(&site, waited);
            }
            pause(waited);
            wait *= 2;
            attempt += 1;
        };
        if heeds {
            let refused = self.site(&site, |site| {
                site.refused = match &result {
                    Ok(_) if downloads => 0,
                    Err(error) if error.refused => site.refused + 1,
                    _ => site.refused,
                };
                site.refused
            });
            if refused == self.retries.refusals && result.as_ref().is_err_and(|error| error.refused) {
                self.inner.hold(&site, None);
            }
        }
        result
    }
}

impl Downloader for Retrying {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        self.attempt(url, true, || self.inner.download_url_content_as_string(url))
    }

    fn download_page(&self, url: &str) -> Result<(String, String)> {
        self.attempt(url, true, || self.inner.download_page(url))
    }

    fn download_html(&self, url: &str) -> Result<String> {
        self.attempt(url, true, || self.inner.download_html(url))
    }

    fn is_html_url(&self, url: &str) -> Result<bool> {
        self.attempt(url, false, || self.inner.is_html_url(url))
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        self.attempt(url, true, || self.inner.download_url_content(url))
    }

    fn will_download(&self, urls: &[String]) {
        self.inner.will_download(urls)
    }

    fn courtesy(&self) -> Courtesy {
        self.inner.courtesy()
    }

    fn hold(&self, site: &str, wait: Option<Duration>) {
        self.inner.hold(site, wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::ErrorCode;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Fails with `failure` until it has been called `failures` times, and
    /// records the holds it receives.
    struct Flaky {
        failures: u32,
        failure: Error,
        asked: AtomicU32,
        courtesy: Courtesy,
        held: Mutex<Vec<(String, Option<Duration>)>>,
    }

    impl Downloader for Flaky {
        fn download_url_content_as_string(&self, _url: &str) -> Result<String> {
            if self.asked.fetch_add(1, Ordering::SeqCst) < self.failures {
                return Err(self.failure.clone());
            }
            Ok("page".to_string())
        }

        fn download_url_content(&self, _url: &str) -> Result<Vec<u8>> {
            Ok(vec![])
        }

        fn courtesy(&self) -> Courtesy {
            self.courtesy
        }

        fn hold(&self, site: &str, wait: Option<Duration>) {
            self.held.lock().unwrap().push((site.to_string(), wait));
        }
    }

    fn retrying_of(failures: u32, failure: Error, courtesy: Courtesy) -> (Arc<Flaky>, Retrying) {
        let flaky = Arc::new(Flaky {
            failures,
            failure,
            asked: AtomicU32::new(0),
            courtesy,
            held: Mutex::new(vec![]),
        });
        let retries = Retries {
            first_wait: Duration::ZERO,
            longest_wait: Duration::from_millis(20),
            ..Retries::default()
        };
        (flaky.clone(), Retrying::new(flaky, retries))
    }

    fn retrying(failures: u32, code: ErrorCode) -> (Arc<Flaky>, Retrying) {
        retrying_of(
            failures,
            Error::with_details("failed".to_string(), code),
            Courtesy::default(),
        )
    }

    const PAGE: &str = "https://site.com/a";

    #[test]
    fn a_transient_failure_is_tried_again_up_to_the_attempts() {
        let (flaky, downloader) = retrying(2, ErrorCode::Transient);
        assert_eq!(downloader.download_url_content_as_string(PAGE).unwrap(), "page");
        assert_eq!(flaky.asked.load(Ordering::SeqCst), 3);

        let (flaky, downloader) = retrying(5, ErrorCode::Transient);
        assert!(downloader
            .download_url_content_as_string(PAGE)
            .unwrap_err()
            .is_transient());
        assert_eq!(flaky.asked.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_failure_trying_again_does_not_change_is_not_tried_again() {
        for code in [ErrorCode::ContentNotFound, ErrorCode::Unspecified] {
            let (flaky, downloader) = retrying(5, code);
            assert_eq!(downloader.download_url_content_as_string(PAGE).unwrap_err().code, code);
            assert_eq!(flaky.asked.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn a_server_that_says_how_long_to_wait_is_waited_for_and_one_that_asks_too_long_is_not_tried_again() {
        let slow_down = |wait| Error::of_http_status("slow down".to_string(), 429, Some(Duration::from_millis(wait)));
        let (flaky, downloader) = retrying_of(1, slow_down(10), Courtesy::default());
        let began = std::time::Instant::now();
        assert_eq!(downloader.download_url_content_as_string(PAGE).unwrap(), "page");
        assert!(began.elapsed() >= Duration::from_millis(10));
        // The downloader is notified, so it can delay queued downloads that have not started yet.
        assert_eq!(
            *flaky.held.lock().unwrap(),
            vec![("https://site.com".to_string(), Some(Duration::from_millis(10)))]
        );

        let (flaky, downloader) = retrying_of(1, slow_down(5_000), Courtesy::default());
        assert!(downloader.download_url_content_as_string(PAGE).unwrap_err().refused);
        assert_eq!(flaky.asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_site_that_keeps_refusing_is_asked_for_no_more_and_another_site_is() {
        let forbidden = Error::of_http_status("forbidden".to_string(), 403, None);
        let (flaky, downloader) = retrying_of(u32::MAX, forbidden.clone(), Courtesy::default());
        for page in 0..5 {
            // Checking what a URL is, which is not a download, does not end a run of refusals.
            assert!(downloader.is_html_url(PAGE).unwrap());
            assert!(
                downloader
                    .download_url_content_as_string(&format!("{}{}", PAGE, page))
                    .unwrap_err()
                    .refused
            );
        }
        assert_eq!(
            *flaky.held.lock().unwrap(),
            vec![("https://site.com".to_string(), None)]
        );
        let left = downloader.download_url_content_as_string(PAGE).unwrap_err();
        assert_eq!(
            left.cause,
            "https://site.com refused 5 downloads in a row, so no more downloads will be requested from it in this fetch: https://site.com/a was skipped"
        );
        assert_eq!(flaky.asked.load(Ordering::SeqCst), 5);
        assert!(
            downloader
                .download_url_content_as_string("https://other.com/a")
                .unwrap_err()
                .refused
        );
        assert_eq!(flaky.asked.load(Ordering::SeqCst), 6);

        // A successful download between two refusals: they are not consecutive.
        let (flaky, downloader) = retrying_of(4, forbidden.clone(), Courtesy::default());
        for _ in 0..9 {
            let _ = downloader.download_url_content_as_string(PAGE);
        }
        assert_eq!(flaky.asked.load(Ordering::SeqCst), 9);

        // A debug build may keep requesting.
        let (flaky, downloader) = retrying_of(
            u32::MAX,
            forbidden,
            Courtesy {
                refusals: false,
                ..Courtesy::default()
            },
        );
        for _ in 0..9 {
            let _ = downloader.download_url_content_as_string(PAGE);
        }
        assert_eq!(flaky.asked.load(Ordering::SeqCst), 9);
        assert!(flaky.held.lock().unwrap().is_empty());
    }
}
