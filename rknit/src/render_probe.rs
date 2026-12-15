//! One installed browser with a temporary profile. Each download worker
//! can use a separate tab. Only page HTML goes through DevTools. The
//! ordinary downloader handles robots.txt, sitemaps, feeds and binary assets.

mod pipe;

use pipe::{Pipe, TIMEOUT};
use rknit_core::contract::{Error, Result};
use rknit_core::web::{check_http_response, Downloader};
use serde_json::{json, Value};
use std::env;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Rendered {
    http: Arc<dyn Downloader>,
    browser: Browser,
}

fn executable() -> Result<PathBuf> {
    if let Some(path) = env::var_os("READKNIT_BROWSER").filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        if path.is_absolute() && path.is_file() {
            return Ok(path);
        }
        return Err(Error::new(
            "Set READKNIT_BROWSER to the full path of a Chrome or Chromium executable",
        ));
    }
    let path = env::var_os("PATH").unwrap_or_default();
    let names = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"];
    let candidates = env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.into_iter().map(move |name| dir.join(name)));
    #[cfg(target_os = "macos")]
    let candidates = candidates.chain(
        ["Google Chrome", "Chromium"]
            .map(|name| PathBuf::from(format!("/Applications/{name}.app/Contents/MacOS/{name}"))),
    );
    candidates.into_iter().find(|path| path.is_file()).ok_or_else(|| {
        Error::new(
            "No Chrome or Chromium found. Set READKNIT_BROWSER to its executable or omit --render for direct HTTP.",
        )
    })
}

impl Rendered {
    pub fn start(http: Arc<dyn Downloader>) -> Result<Self> {
        let program = executable()?;
        let profile = tempfile::tempdir()?;
        let (local, remote) = UnixStream::pair()?;
        let pipe = Pipe::new(local)?;
        // Chrome expects the DevTools pipe on descriptors 3 and 4. The shell
        // only redirects descriptors. All arguments are passed separately.
        let child = Command::new("/bin/sh")
            .args(["-c", r#"exec "$@" 3<&0 4>&1 </dev/null >/dev/null"#, "rknit-render"])
            .arg(&program)
            .args([
                "--headless",
                "--remote-debugging-pipe",
                "--no-first-run",
                "--disable-background-networking",
                // A waiting chapter is usually in a background tab. Its
                // timers need to run during the same grace period as the
                // foreground chapter's timers.
                "--disable-background-timer-throttling",
                "--disable-renderer-backgrounding",
            ])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg("about:blank")
            .stdin(OwnedFd::from(remote.try_clone()?))
            .stdout(OwnedFd::from(remote))
            .stderr(Stdio::null())
            .spawn()?;
        let browser = Browser {
            child,
            _profile: profile,
            pipe,
        };
        browser
            .pipe
            .call(None, "Browser.setDownloadBehavior", json!({"behavior":"deny"}))
            .map_err(|err| {
                Error::new(format!(
                    "Could not start {}. Check READKNIT_BROWSER. {}",
                    program.display(),
                    err.cause
                ))
            })?;
        Ok(Self { http, browser })
    }
}

impl Downloader for Rendered {
    fn download_page(&self, url: &str) -> Result<(String, String)> {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err(Error::new("--render only accepts HTTP and HTTPS pages"));
        }
        let browser = &self.browser;
        let tab = browser
            .pipe
            .call(None, "Target.createTarget", json!({"url":"about:blank"}))?;
        let result = browser.snapshot(&tab["targetId"], url);
        let _ = browser.pipe.call(None, "Target.closeTarget", tab);
        result
    }

    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        self.http.download_url_content_as_string(url)
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        self.http.download_url_content(url)
    }
}

struct Browser {
    child: Child,
    _profile: tempfile::TempDir,
    pipe: Pipe,
}

impl Browser {
    fn snapshot(&self, target: &Value, url: &str) -> Result<(String, String)> {
        let attached = self.pipe.call(
            None,
            "Target.attachToTarget",
            json!({"targetId":target, "flatten":true}),
        )?;
        let session = attached["sessionId"]
            .as_str()
            .ok_or_else(|| Error::new("Could not attach to Chrome tab"))?;
        let call = |method, params| self.pipe.call(Some(session), method, params);
        call("Page.enable", json!({}))?;
        call("Network.enable", json!({}))?;
        self.pipe.watch(session, |events| {
            let nav = call("Page.navigate", json!({"url":url}))?;
            if nav["isDownload"] == true {
                return Err(Error::new(format!("{url} is a download")));
            }
            if let Some(reason) = nav["errorText"].as_str() {
                return Err(Error::new(format!("Chrome could not load {url}: {reason}")));
            }
            wait_for_document(events, &nav["frameId"], url)
        })?;
        let result = call(
            "Runtime.evaluate",
            json!({
                "expression": "({html: document.documentElement.outerHTML, type: document.contentType, url: location.href})",
                "returnByValue": true
            }),
        )?;
        let page = &result["result"]["value"];
        if !matches!(page["type"].as_str(), Some("text/html" | "application/xhtml+xml")) {
            return Err(Error::new(format!("{url} did not return an HTML page")));
        }
        match (page["html"].as_str(), page["url"].as_str()) {
            (Some(html), Some(address)) if address.starts_with("http://") || address.starts_with("https://") => {
                Ok((html.to_owned(), address.to_owned()))
            }
            _ => Err(Error::new(format!("Chrome returned no web page for {url}"))),
        }
    }
}

/// Wait one second after load, independently per tab. A new main document
/// during that second restarts the wait. Ignore responses from iframes.
fn wait_for_document(events: Receiver<Value>, frame: &Value, url: &str) -> Result<()> {
    let deadline = Instant::now() + TIMEOUT;
    let mut ready = None;
    let mut response = None;
    loop {
        let until = ready.unwrap_or(deadline).min(deadline);
        let event = match events.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) if ready == Some(until) => break,
            Err(RecvTimeoutError::Timeout) => return Err(Error::new(format!("Chrome timed out loading {url}"))),
            Err(RecvTimeoutError::Disconnected) => return Err(pipe::lost_tab()),
        };
        if event["method"] == "Network.responseReceived" && event["params"]["frameId"] == *frame {
            response = Some(event);
            ready = None;
        } else if event["method"] == "Page.loadEventFired" && response.is_some() {
            ready = Some(Instant::now() + Duration::from_secs(1));
        }
    }
    let event = response.ok_or_else(|| Error::new("Chrome returned no document response"))?;
    let response = &event["params"]["response"];
    let status = response["status"]
        .as_u64()
        .ok_or_else(|| Error::new("Chrome returned no HTTP status"))?;
    check_http_response(status as u16, "rendering", url, |name| {
        response["headers"]
            .as_object()?
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))?
            .1
            .as_str()
    })
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.pipe.close_browser();
        for _ in 0..40 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
