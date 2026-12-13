//! Progress reporting and cancellation hooks for document fetches.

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

/// Receives download progress events and controls cancellation and failure
/// handling during a fetch.
pub trait ProgressTracker: Sync + Send {
    /// Called after a page or image finishes downloading.
    fn did_download(&self, download: Download);
    /// Called when a download fails. Return `Ok(())` to skip the failed item
    /// and continue, or `Err(error)` to abort the fetch.
    fn did_fail(&self, download: Download, error: Error) -> Result<()>;

    /// Announces the number of pages about to be downloaded in the next batch.
    /// Batch counts sum to the total number of pages fetched (requested pages
    /// plus any followed internal links).
    fn will_download_pages(&self, count: u16);
    /// Announces the number of images about to be downloaded in the next batch.
    fn will_download_images(&self, count: u16);

    /// Returns `true` if the fetch should stop (for example, because the user
    /// cancelled it). Checked before starting each download and before storing
    /// the document; in-flight downloads finish before failing with
    /// [`Error::cancelled`].
    fn is_cancelled(&self) -> bool {
        false
    }

    /// Offers a snapshot of the document built from pages downloaded so far so
    /// clients can preview or read early chapters while remaining pages download.
    /// Unread pages appear as empty placeholder sections listed in `missing`.
    ///
    /// Called as requested pages arrive, starting once the first readable page
    /// has arrived (because that page supplies the document's metadata).
    /// Call `so_far()` only when a snapshot is needed; no document is built
    /// unless invoked.
    fn read_so_far(&self, _so_far: &dyn Fn() -> Document) {}
}

/// No-op tracker that ignores progress and aborts on the first failure.
pub struct NullTracker;

impl ProgressTracker for NullTracker {
    fn did_download(&self, _download: Download) {}
    fn did_fail(&self, _download: Download, error: Error) -> Result<()> {
        Err(error)
    }
    fn will_download_pages(&self, _count: u16) {}
    fn will_download_images(&self, _count: u16) {}
}

/// Completed and announced download counts for one asset kind (`done` includes
/// failed downloads; `coming` is the total announced so far).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Count {
    pub done: u32,
    pub coming: u32,
}

/// A page or image download failure. `code` indicates whether retrying may
/// succeed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failure {
    pub url: String,
    /// `text/html` for a page, or the image's media type for an image
    pub media_type: String,
    pub cause: String,
    pub code: ErrorCode,
}

/// Cumulative fetch progress. Images are announced after pages finish
/// downloading, so `coming` grows as a fetch progresses.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Progress {
    pub pages: Count,
    pub images: Count,
    /// Download failures in the order they were reported.
    pub failures: Vec<Failure>,
}

impl Progress {
    /// Returns the total number of completed downloads (pages and images).
    pub fn done(&self) -> u32 {
        self.pages.done + self.images.done
    }

    /// Returns the total number of announced downloads (pages and images).
    pub fn coming(&self) -> u32 {
        self.pages.coming + self.images.coming
    }
}

/// Progress tracker for clients displaying fetch progress and failures.
/// Maintains a running [`Progress`] snapshot and invokes `told` after each
/// completed download (with the [`Failure`] if it failed). Continues past
/// failures unless `strict` is `true`, in which case the first failure aborts
/// the fetch.
pub struct Following {
    strict: bool,
    progress: Mutex<Progress>,
    told: Box<Told>,
}

/// Callback invoked by [`Following`] after each download completes.
type Told = dyn Fn(&Progress, Option<&Failure>) + Send + Sync;

impl Following {
    /// Creates a tracker that invokes `told` after each download. When
    /// `strict` is `true`, the first download failure stops the fetch.
    pub fn new(strict: bool, told: impl Fn(&Progress, Option<&Failure>) + Send + Sync + 'static) -> Following {
        Following {
            strict,
            progress: Mutex::default(),
            told: Box::new(told),
        }
    }

    /// Returns the current fetch progress (or final progress once complete).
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
