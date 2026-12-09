//! Progress reporting: how a read reports its progress so that the user can
//! follow it.

use crate::contract::{Error, ErrorCode, Result};
use crate::ir::Document;
use serde::Serialize;
use std::sync::Mutex;

/// One download of a read: a page or an image.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Download<'a> {
    pub url: &'a str,
    /// `text/html` for a page, or the image's media type for an image
    pub media_type: &'a str,
}

impl Download<'_> {
    /// The media type that identifies a page.
    pub const PAGE: &'static str = "text/html";

    /// Returns whether the download is a page rather than an image.
    pub fn is_page(&self) -> bool {
        self.media_type == Self::PAGE
    }
}

/// Receives the progress of a read and controls it. The read reports each
/// download that finishes or fails and how many downloads are coming, and
/// asks the tracker whether to stop.
pub trait ProgressTracker: Sync + Send {
    /// Called when a page or an image has been downloaded.
    fn did_download(&self, download: Download);
    /// Called when a download fails. Returns `Ok` to let the read continue
    /// without the failed item, or `Err` to stop the read.
    fn did_fail(&self, download: Download, error: Error) -> Result<()>;

    /// Called with the number of pages the read is about to download. A read
    /// announces each batch of pages or images before it starts, so the
    /// counts add up to everything the read downloads: its pages, the images
    /// they show, then the pages they link to and their images when those
    /// links are followed.
    fn will_download_pages(&self, count: u16);
    /// Like `will_download_pages`, for images.
    fn will_download_images(&self, count: u16);

    /// Returns whether the read must stop now, for example because the user
    /// cancelled it. The read calls this before each download starts (a
    /// download in progress finishes first) and before it stores what it
    /// read. A read that is told to stop fails with `Error::cancelled` and
    /// stores nothing.
    fn is_cancelled(&self) -> bool {
        false
    }

    /// Offers the document as read so far, for a tracker that lets the user
    /// read it while the read continues. `so_far` builds that document: the
    /// pages already read are in their positions, and the pages not read yet
    /// are empty sections listed as missing.
    ///
    /// A read calls this as the requested pages arrive, starting when the
    /// first readable page has arrived, because the first page determines
    /// the document's details. The tracker calls `so_far` when it wants, as
    /// rarely as it likes. No document is built unless the tracker calls it.
    fn read_so_far(&self, _so_far: &dyn Fn() -> Document) {}
}

/// A tracker that reports nothing and stops the read at the first failure.
pub struct NullTracker;

impl ProgressTracker for NullTracker {
    fn did_download(&self, _download: Download) {}
    fn did_fail(&self, _download: Download, error: Error) -> Result<()> {
        Err(error)
    }
    fn will_download_pages(&self, _count: u16) {}
    fn will_download_images(&self, _count: u16) {}
}

/// The number of downloads of one kind that a read has finished (`done`,
/// which includes the failed ones) out of those it has announced (`coming`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Count {
    pub done: u32,
    pub coming: u32,
}

/// A page or an image that a read could not download, and the reason. `code`
/// indicates whether a retry may help.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failure {
    pub url: String,
    /// `text/html` for a page, or the image's media type for an image
    pub media_type: String,
    pub cause: String,
    pub code: ErrorCode,
}

/// The progress of a read. A read announces its images after its pages have
/// arrived, so the `coming` counts grow during the read.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Progress {
    pub pages: Count,
    pub images: Count,
    /// Every download that failed, in the order the read reported them
    pub failures: Vec<Failure>,
}

impl Progress {
    /// Returns the number of finished downloads, of both kinds.
    pub fn done(&self) -> u32 {
        self.pages.done + self.images.done
    }

    /// Returns the number of downloads the read has announced, of both kinds.
    pub fn coming(&self) -> u32 {
        self.pages.coming + self.images.coming
    }
}

/// A tracker for a client that shows the progress of a read and the items it
/// could not download. It keeps the read's `Progress` and calls `told` each
/// time a download finishes, with the failure if the download failed. It
/// lets the read continue past each failure, or stops the read at the first
/// failure when `strict` is set.
pub struct Following {
    strict: bool,
    progress: Mutex<Progress>,
    told: Box<Told>,
}

/// The callback a `Following` notifies its client through. It receives the
/// read's progress, and the failure if the download that just finished
/// failed.
type Told = dyn Fn(&Progress, Option<&Failure>) + Send + Sync;

impl Following {
    /// Creates a tracker that calls `told` for each download. When `strict`
    /// is set, the read stops at the first download that fails.
    pub fn new(strict: bool, told: impl Fn(&Progress, Option<&Failure>) + Send + Sync + 'static) -> Following {
        Following {
            strict,
            progress: Mutex::default(),
            told: Box::new(told),
        }
    }

    /// Returns the read's current progress, or its final progress once the
    /// read is over.
    pub fn progress(&self) -> Progress {
        self.so_far().clone()
    }

    fn so_far(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Records one more finished download. `told` is called before the next
    /// download is counted, so it receives the downloads in order.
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

    fn will_download_pages(&self, count: u16) {
        self.so_far().pages.coming += count as u32;
    }

    fn will_download_images(&self, count: u16) {
        self.so_far().images.coming += count as u32;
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
