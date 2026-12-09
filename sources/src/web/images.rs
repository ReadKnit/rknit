//! Downloads the images a page shows into the document's assets. Each image
//! that the content displays from the web becomes an asset, and the content
//! is updated to reference it.

use super::Downloader;
use rknit_api::contract::Result;
use rknit_api::contract::{visit_inlines, visit_inlines_mut};
use rknit_api::contract::{Download, Error, ProgressTracker};
use rknit_api::ir::{Asset, Block, ImageSource, Inline, MimeType, Missing, MissingKind};
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;
use url::Url;

/// The folder of the downloaded images, in their asset paths.
const MEDIA_FOLDER: &str = "Images";

/// Downloads the images that the pages display from the web, concurrently,
/// and updates the content (each page's blocks) to reference them. The
/// observer is notified of the image count before the first download.
/// `downloaded` maps the address of every image the document already has to
/// its asset path, so each image is downloaded once. New images are added
/// to it and to `assets`. With `only`, only the images named there are
/// downloaded. An image that cannot be downloaded keeps its web address,
/// and the fetch continues without it, unless the observer stops the fetch
/// at that failure, in which case that error is returned. An image that
/// failed with a transient error is added to `missing`, to be retried.
#[allow(clippy::too_many_arguments)]
pub(super) fn download_images(
    pages: &mut [&mut [Block]],
    only: Option<&HashSet<String>>,
    downloaded: &mut HashMap<String, String>,
    assets: &mut Vec<Asset>,
    missing: &mut Vec<Missing>,
    jobs: usize,
    downloader: &Arc<dyn Downloader>,
    observer: &Arc<dyn ProgressTracker>,
) -> Result<()> {
    // Each image by the address of its largest copy, with its smaller copies.
    let mut wanted: Vec<(String, Vec<String>)> = vec![];
    for blocks in pages.iter() {
        visit_inlines(blocks, &mut |inline| {
            if let Inline::Image {
                source: ImageSource::Remote { url, smaller },
                ..
            } = inline
            {
                // Only an image on the web can be downloaded. An image inlined in the
                // page (a data: URL) is left unchanged.
                let on_the_web = url.starts_with("http://") || url.starts_with("https://");
                let asked = only.is_none_or(|only| only.contains(url));
                if on_the_web
                    && asked
                    && !downloaded.contains_key(url)
                    && !wanted.iter().any(|(wanted, ..)| wanted == url)
                {
                    wanted.push((url.clone(), smaller.clone()));
                }
            }
        });
    }
    if !wanted.is_empty() {
        observer.will_download_images(u16::try_from(wanted.len()).unwrap_or(u16::MAX));
        downloader.will_download(&wanted.iter().map(|(url, ..)| url.clone()).collect::<Vec<_>>());
    }

    let (sender, receiver) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let pool = super::jobs::Jobs::new(jobs);
    for (url, smaller) in wanted.clone() {
        let sender = sender.clone();
        let stop = stop.clone();
        let downloader = downloader.clone();
        let observer = observer.clone();
        pool.run(move || {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            // If the tracker cancels the read, no further image is downloaded.
            if observer.is_cancelled() {
                stop.store(true, Ordering::Relaxed);
                let _ = sender.send(Downloaded::Stop(Error::cancelled()));
                return;
            }
            // Try the largest copy first. A smaller copy is tried only when a
            // larger one cannot be downloaded.
            let mut failure = None;
            for copy in std::iter::once(&url).chain(&smaller) {
                match download_image(downloader.as_ref(), copy) {
                    Ok((data, mime_type)) => {
                        observer.did_download(Download {
                            url: copy,
                            media_type: mime_type.to_str(),
                        });
                        let path = format!("{}/{}.{}", MEDIA_FOLDER, stable_name(copy), mime_type.extension());
                        let _ = sender.send(Downloaded::Image(url.clone(), Asset { path, mime_type, data }));
                        return;
                    }
                    Err(error) => failure = Some(error),
                }
            }
            // No copy downloaded: the image keeps its web address. If the observer
            // stops the fetch, the remaining images are not downloaded either.
            if let Some(error) = failure {
                if error.is_transient() {
                    let _ = sender.send(Downloaded::Missing(Missing {
                        address: url.clone(),
                        kind: MissingKind::Image,
                        reason: error.cause.clone(),
                    }));
                }
                // Until the image is downloaded, its address is the only hint of its type.
                let expected_type = mime_type_for_asset_file_name(url.as_str()).unwrap_or(MimeType::JPEG);
                if observer
                    .did_fail(
                        Download {
                            url: &url,
                            media_type: expected_type.to_str(),
                        },
                        error.clone(),
                    )
                    .is_err()
                {
                    stop.store(true, Ordering::Relaxed);
                    let _ = sender.send(Downloaded::Stop(error));
                }
            }
        });
    }
    // The receiver ends once every download has dropped its sender.
    drop(sender);
    let mut fetched: HashMap<String, Asset> = HashMap::new();
    for downloaded in receiver {
        match downloaded {
            Downloaded::Image(url, asset) => {
                fetched.insert(url, asset);
            }
            Downloaded::Missing(item) => missing.push(item),
            Downloaded::Stop(error) => return Err(error),
        }
    }
    // In the order the content shows them, so the same page produces the same book.
    for (url, ..) in wanted {
        if let Some(asset) = fetched.remove(&url) {
            downloaded.insert(url, asset.path.clone());
            if !assets.iter().any(|kept| kept.path == asset.path) {
                assets.push(asset);
            }
        }
    }
    for blocks in pages.iter_mut() {
        visit_inlines_mut(blocks, &mut |inline| {
            if let Inline::Image { source, .. } = inline {
                if let ImageSource::Remote { url, .. } = source {
                    if let Some(path) = downloaded.get(url.as_str()) {
                        *source = ImageSource::Asset { path: path.clone() };
                    }
                }
            }
        });
    }
    Ok(())
}

/// The outcome of downloading one image.
enum Downloaded {
    /// The image, by the address of its largest copy.
    Image(String, Asset),
    Missing(Missing),
    /// The observer stops the fetch at this failure.
    Stop(Error),
}

/// Downloads one copy of an image, as the site served it.
fn download_image(downloader: &dyn Downloader, url: &str) -> Result<(Vec<u8>, MimeType)> {
    let data = downloader.download_url_content(url)?;
    // The bytes a server sends do not always match the address: a CDN may
    // answer a `.png` address with a JPEG. The bytes determine the type.
    let mime_type = image_type_of(&data).ok_or_else(|| {
        rknit_api::contract::Error::new(format!(
            "{} is not an image a book can hold (PNG, JPEG, GIF, SVG or WebP)",
            url
        ))
    })?;
    Ok((data, mime_type))
}

/// Reads the image type from the first bytes of the file.
fn image_type_of(data: &[u8]) -> Option<MimeType> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(MimeType::PNG)
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(MimeType::JPEG)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(MimeType::GIF)
    } else if data.len() > 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Some(MimeType::WEBP)
    } else {
        // An SVG starts with its root element, or with what XML allows before
        // it. A page that contains an SVG somewhere inside it is not an image.
        let opening = String::from_utf8_lossy(&data[..data.len().min(2048)]);
        let opening = opening.trim_start_matches('\u{feff}').trim_start();
        let before_its_element = ["<?xml", "<!--", "<!DOCTYPE svg"]
            .iter()
            .any(|start| opening.starts_with(start));
        (opening.starts_with("<svg") || before_its_element && opening.contains("<svg")).then_some(MimeType::SVG)
    }
}

/// Returns a file name that is the same every time the same address is
/// saved, so a book exported twice produces the same output (FNV-1a of the
/// address).
fn stable_name(url: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in url.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

/// Returns the type that the extension of an image's address indicates,
/// when it is a type a book can contain.
fn mime_type_for_asset_file_name(url: &str) -> Option<MimeType> {
    let url = Url::parse(url).ok()?;
    let (_, extension) = url.path_segments()?.next_back()?.rsplit_once('.')?;
    MimeType::of_extension(extension)
}

#[cfg(test)]
mod tests {

    use super::*;
    use rknit_api::contract::{Download, NullTracker, ProgressTracker};
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::Arc;
    #[test]
    fn the_address_of_an_image_hints_at_its_type() {
        assert_eq!(
            Some(MimeType::JPEG),
            mime_type_for_asset_file_name("https://cdn.example.com/max/60/1*q3TallyPondW0rk_7Hx.jpeg?q=20")
        );
    }

    struct CountingDownloader {
        count: Arc<AtomicUsize>,
    }

    impl Downloader for CountingDownloader {
        fn download_url_content_as_string(&self, _url: &str) -> Result<String> {
            Ok(String::new())
        }

        fn download_url_content(&self, _url: &str) -> Result<Vec<u8>> {
            self.count.fetch_add(1, AtomicOrdering::SeqCst);
            // A JPEG, regardless of the extension in the requested address.
            Ok(vec![0xFF, 0xD8, 0xFF, 0xE0])
        }
    }

    #[test]
    fn an_image_is_kept_as_the_site_gave_it_its_bytes_saying_its_type() {
        // An image as the tutorials test site serves it, in WebP.
        let webp = include_bytes!(concat!(
            env!("READKNIT_FIXTURES"),
            "/tutorials/",
            "https_media_tutorials_example_uploads_2024_03_pie_chart_webp"
        ));
        assert_eq!(image_type_of(webp), Some(MimeType::WEBP));
        assert_eq!(image_type_of(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(MimeType::JPEG));

        // Data that is not an image is rejected.
        assert_eq!(image_type_of(b"<html><body>Not found</body></html>"), None);
        assert_eq!(
            image_type_of(b"<!DOCTYPE html><html><body><svg viewBox=\"0 0 1 1\"/>Not found</body></html>"),
            None
        );
        assert_eq!(
            image_type_of(b"<?xml version=\"1.0\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
            Some(MimeType::SVG)
        );
        assert_eq!(
            image_type_of(b"\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
            Some(MimeType::SVG)
        );
        assert_eq!(image_type_of(b"RIFF\0\0\0\0"), None);
    }

    #[test]
    fn an_image_shown_twice_is_downloaded_once() {
        let image = || Inline::Image {
            source: ImageSource::Remote {
                url: "http://example.com/a.png".to_string(),
                smaller: vec![],
            },
            alt: String::new(),
        };
        let mut blocks = vec![Block::paragraph(vec![image(), image()])];
        let count = Arc::new(AtomicUsize::new(0));
        let downloader: Arc<dyn Downloader> = Arc::new(CountingDownloader { count: count.clone() });
        let observer: Arc<dyn ProgressTracker> = Arc::new(NullTracker {});
        let mut downloaded = HashMap::new();
        let mut assets = vec![];
        download_images(
            &mut [blocks.as_mut_slice()],
            None,
            &mut downloaded,
            &mut assets,
            &mut vec![],
            2,
            &downloader,
            &observer,
        )
        .unwrap();
        assert_eq!(count.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(assets.len(), 1);
        // Named after its address and typed by its bytes, not by the `.png`.
        assert_eq!(assets[0].mime_type, MimeType::JPEG);
        assert_eq!(
            assets[0].path,
            format!("Images/{}.jpg", stable_name("http://example.com/a.png"))
        );
        let shown = ImageSource::Asset {
            path: assets[0].path.clone(),
        };
        let mut sources = vec![];
        visit_inlines(&blocks, &mut |inline| {
            if let Inline::Image { source, .. } = inline {
                sources.push(source.clone());
            }
        });
        assert_eq!(sources, [shown.clone(), shown]);

        // A later page that shows it again uses the same asset.
        let mut later = vec![Block::paragraph(vec![image()])];
        download_images(
            &mut [later.as_mut_slice()],
            None,
            &mut downloaded,
            &mut assets,
            &mut vec![],
            2,
            &downloader,
            &observer,
        )
        .unwrap();
        assert_eq!(count.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(assets.len(), 1);
    }

    /// Serves the image copies it has, and records the reported failures.
    struct SomeCopies {
        held: Vec<&'static str>,
        failures: std::sync::Mutex<Vec<String>>,
    }

    impl Downloader for SomeCopies {
        fn download_url_content_as_string(&self, _url: &str) -> Result<String> {
            Ok(String::new())
        }

        fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
            if self.held.contains(&url) {
                Ok(b"\x89PNG\r\n\x1a\n".to_vec())
            } else {
                Err(rknit_api::contract::Error::new(format!("No copy at {}", url)))
            }
        }
    }

    impl ProgressTracker for SomeCopies {
        fn did_download(&self, _download: Download) {}
        fn did_fail(&self, download: Download, _error: rknit_api::contract::Error) -> Result<()> {
            let Download { url, .. } = download;
            self.failures.lock().unwrap().push(url.to_string());
            Ok(())
        }
        fn will_download_pages(&self, _number_of_links: u16) {}
        fn will_download_images(&self, _number_of_images: u16) {}
    }

    #[test]
    fn the_largest_copy_there_is_is_downloaded() {
        let image = |name: &str| Inline::Image {
            source: ImageSource::Remote {
                url: format!("http://example.com/{}.png", name),
                smaller: vec![
                    format!("http://example.com/{}-650.png", name),
                    format!("http://example.com/{}-480.png", name),
                ],
            },
            alt: String::new(),
        };
        let mut blocks = vec![Block::paragraph(vec![image("whole"), image("scaled"), image("gone")])];
        let copies = Arc::new(SomeCopies {
            // The largest copy of the first image, a smaller copy of the
            // second, and no copy of the third.
            held: vec![
                "http://example.com/whole.png",
                "http://example.com/scaled-650.png",
                "http://example.com/scaled-480.png",
            ],
            failures: Default::default(),
        });
        let downloader: Arc<dyn Downloader> = copies.clone();
        let observer: Arc<dyn ProgressTracker> = copies.clone();
        let mut downloaded = HashMap::new();
        let mut assets = vec![];
        let mut missing = vec![];
        download_images(
            &mut [blocks.as_mut_slice()],
            None,
            &mut downloaded,
            &mut assets,
            &mut missing,
            2,
            &downloader,
            &observer,
        )
        .unwrap();
        // A missing file is not a transient failure: there is nothing to retry.
        assert!(missing.is_empty());

        let stored = |copy: &str| ImageSource::Asset {
            path: format!("Images/{}.png", stable_name(copy)),
        };
        let mut sources = vec![];
        visit_inlines(&blocks, &mut |inline| {
            if let Inline::Image { source, .. } = inline {
                sources.push(source.clone());
            }
        });
        assert_eq!(sources[0], stored("http://example.com/whole.png"));
        assert_eq!(sources[1], stored("http://example.com/scaled-650.png"));
        assert!(matches!(&sources[2], ImageSource::Remote { url, .. } if url == "http://example.com/gone.png"));
        assert_eq!(assets.len(), 2);
        // Only the image with no downloadable copy is a failure.
        assert_eq!(*copies.failures.lock().unwrap(), ["http://example.com/gone.png"]);
    }
}
