use crate::contract::{Error, ErrorCode, Result};
use crate::ir::Document;
use serde::Serialize;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Download<'a> {
    pub url: &'a str,
    pub media_type: &'a str,
}

impl Download<'_> {
    pub const PAGE: &'static str = "text/html";

    pub fn is_page(&self) -> bool {
        self.media_type == Self::PAGE
    }
}

pub trait ProgressTracker: Sync + Send {
    fn did_download(&self, download: Download);
    fn did_fail(&self, download: Download, error: Error) -> Result<()>;

    fn will_download_pages(&self, count: u32);
    fn will_download_images(&self, count: u32);

    fn is_cancelled(&self) -> bool {
        false
    }

    /// Return false to skip snapshot preparation and defer site policy lookups.
    /// Existing observers may implement only read_so_far.
    fn takes_snapshots(&self) -> bool {
        true
    }

    fn read_so_far(&self, _so_far: &dyn Fn() -> Document) {}
}

pub struct NullTracker;

impl ProgressTracker for NullTracker {
    fn takes_snapshots(&self) -> bool {
        false
    }
    fn did_download(&self, _download: Download) {}
    fn did_fail(&self, _download: Download, error: Error) -> Result<()> {
        Err(error)
    }
    fn will_download_pages(&self, _count: u32) {}
    fn will_download_images(&self, _count: u32) {}
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Count {
    pub done: u32,
    pub coming: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failure {
    pub url: String,
    pub media_type: String,
    pub cause: String,
    pub code: ErrorCode,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Progress {
    pub pages: Count,
    pub images: Count,
    pub failures: Vec<Failure>,
}

impl Progress {
    pub fn done(&self) -> u32 {
        self.pages.done + self.images.done
    }

    pub fn coming(&self) -> u32 {
        self.pages.coming + self.images.coming
    }
}

pub struct Following {
    strict: bool,
    progress: Mutex<Progress>,
    told: Box<Told>,
}

type Told = dyn Fn(&Progress, Option<&Failure>) + Send + Sync;

impl Following {
    pub fn new(strict: bool, told: impl Fn(&Progress, Option<&Failure>) + Send + Sync + 'static) -> Following {
        Following {
            strict,
            progress: Mutex::default(),
            told: Box::new(told),
        }
    }

    pub fn progress(&self) -> Progress {
        self.so_far().clone()
    }

    fn so_far(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn finished(&self, download: Download, error: Option<&Error>) {
        let mut progress = self.so_far();
        if download.is_page() {
            progress.pages.done += 1;
        } else {
            progress.images.done += 1;
        }
        if let Some(error) = error {
            progress.failures.push(Failure {
                url: download.url.to_string(),
                media_type: download.media_type.to_string(),
                cause: error.cause.clone(),
                code: error.code,
            });
        }
        (self.told)(&progress, error.and(progress.failures.last()));
    }
}

impl ProgressTracker for Following {
    fn takes_snapshots(&self) -> bool {
        false
    }

    fn did_download(&self, download: Download) {
        self.finished(download, None);
    }

    fn did_fail(&self, download: Download, error: Error) -> Result<()> {
        self.finished(download, Some(&error));
        if self.strict {
            Err(error)
        } else {
            Ok(())
        }
    }

    fn will_download_pages(&self, count: u32) {
        self.so_far().pages.coming += count;
    }

    fn will_download_images(&self, count: u32) {
        self.so_far().images.coming += count;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_read_followed_is_counted_and_goes_on_past_a_failure_unless_strict() {
        let heard = Arc::new(Mutex::new(vec![]));
        let hears = heard.clone();
        let following = Following::new(false, move |progress, failure| {
            hears.lock().unwrap().push((
                progress.pages,
                progress.images,
                failure.map(|failure| failure.cause.clone()),
            ));
        });
        let page = Download {
            url: "http://example.com/one",
            media_type: Download::PAGE,
        };
        let image = Download {
            url: "http://example.com/one.png",
            media_type: "image/png",
        };
        following.will_download_pages(1);
        following.did_download(page);
        following.will_download_images(1);
        assert!(following
            .did_fail(
                image,
                Error::with_details("Gone".to_string(), ErrorCode::ContentNotFound)
            )
            .is_ok());

        let one = Count { done: 1, coming: 1 };
        assert_eq!(
            *heard.lock().unwrap(),
            [(one, Count::default(), None), (one, one, Some("Gone".to_string()))]
        );
        let progress = following.progress();
        assert_eq!(
            (progress.failures.len(), progress.failures[0].url.as_str()),
            (1, "http://example.com/one.png")
        );
        assert_eq!(progress.failures[0].code, ErrorCode::ContentNotFound);

        let strict = Following::new(true, |_, _| {});
        assert!(strict.did_fail(image, Error::new("Gone")).is_err());
    }
}
