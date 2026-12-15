//! Opt-in experiment: one installed browser, one temporary profile, one tab
//! at a time. Only page HTML goes through DevTools. The ordinary downloader
//! still handles robots.txt, sitemaps, feeds and binary assets.

use rknit_core::contract::{Error, Result};
use rknit_core::web::Downloader;
use serde_json::{json, Value};
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Rendered {
    http: Arc<dyn Downloader>,
    browser: Mutex<Browser>,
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
            ])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg("about:blank")
            .stdin(OwnedFd::from(remote.try_clone()?))
            .stdout(OwnedFd::from(remote))
            .stderr(Stdio::null())
            .spawn()?;
        let mut browser = Browser {
            child,
            _profile: profile,
            pipe: BufReader::new(local),
            id: 0,
        };
        browser
            .call(None, "Browser.setDownloadBehavior", json!({"behavior":"deny"}))
            .map_err(|err| {
                Error::new(format!(
                    "Could not start {}. Check READKNIT_BROWSER. {}",
                    program.display(),
                    err.cause
                ))
            })?;
        Ok(Self {
            http,
            browser: Mutex::new(browser),
        })
    }
}

impl Downloader for Rendered {
    fn download_page(&self, url: &str) -> Result<(String, String)> {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err(Error::new("--render only accepts HTTP and HTTPS pages"));
        }
        let mut browser = self.browser.lock().map_err(|_| Error::new("Browser unavailable"))?;
        let tab = browser.call(None, "Target.createTarget", json!({"url":"about:blank"}))?;
        let result = browser.snapshot(&tab["targetId"], url);
        let _ = browser.call(None, "Target.closeTarget", tab);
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
    pipe: BufReader<UnixStream>,
    id: u64,
}

impl Browser {
    // DevTools pipe messages are NUL-terminated JSON. Only one call is
    // outstanding, so unrelated events and late replies can be skipped.
    fn receive(&mut self, matches: impl Fn(&Value) -> bool) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| Error::new("Chrome timed out"))?;
            self.pipe.get_ref().set_read_timeout(Some(left))?;
            let mut buf = vec![];
            match self.pipe.read_until(0, &mut buf) {
                Ok(0) => return Err(Error::new("Chrome closed the DevTools pipe")),
                Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                    return Err(Error::new("Chrome timed out"))
                }
                Err(e) => return Err(e.into()),
                Ok(_) => {}
            }
            buf.pop();
            let msg = serde_json::from_slice(&buf).map_err(|e| Error::new(e.to_string()))?;
            if matches(&msg) {
                return Ok(msg);
            }
        }
    }

    fn call(&mut self, session: Option<&Value>, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let id = self.id;
        let mut msg = json!({"id":id, "method":method, "params":params});
        if let Some(session) = session {
            msg["sessionId"] = session.clone();
        }
        write!(self.pipe.get_mut(), "{msg}\0")?;
        let mut answer = self.receive(|msg| msg["id"] == id)?;
        if let Some(error) = answer.get("error") {
            return Err(Error::new(format!("{method}: {error}")));
        }
        Ok(answer["result"].take())
    }

    fn snapshot(&mut self, target: &Value, url: &str) -> Result<(String, String)> {
        let attached = self.call(
            None,
            "Target.attachToTarget",
            json!({"targetId":target, "flatten":true}),
        )?;
        let session = &attached["sessionId"];
        self.call(Some(session), "Page.enable", json!({}))?;
        let nav = self.call(Some(session), "Page.navigate", json!({"url":url}))?;
        if nav["isDownload"] == true {
            return Err(Error::new(format!("{url} is a download")));
        }
        if let Some(reason) = nav["errorText"].as_str() {
            return Err(Error::new(format!("Chrome could not load {url}: {reason}")));
        }
        self.receive(|msg| msg["sessionId"] == *session && msg["method"] == "Page.loadEventFired")?;
        // A deliberately simple grace period for async content in this probe.
        std::thread::sleep(Duration::from_secs(1));
        let result = self.call(
            Some(session),
            "Runtime.evaluate",
            json!({
                "expression": "({
                html: document.documentElement.outerHTML,
                type: document.contentType,
                url: location.href,
                status: performance.getEntriesByType('navigation')[0]?.responseStatus
            })",
                "returnByValue": true
            }),
        )?;
        let page = &result["result"]["value"];
        if let Some(status) = page["status"].as_u64().filter(|n| *n >= 400) {
            return Err(Error::of_http_status(
                format!("HTTP {status} at {url}"),
                status as u16,
                None,
            ));
        }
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

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self
            .pipe
            .get_mut()
            .write_all(b"{\"id\":0,\"method\":\"Browser.close\"}\0");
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
