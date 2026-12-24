use super::{Downloader, Fetch};
use rknit_api::contract::{visit_inlines, visit_inlines_mut, Download, Error, Result};
use rknit_api::ir::{Asset, Block, ImageSource, Inline, MimeType, Missing, MissingKind};
use std::collections::{HashMap, HashSet};
use url::Url;

const MEDIA_FOLDER: &str = "Images";

pub(super) fn remote_images(blocks: &[Block], mut visit: impl FnMut(&str, &[String])) {
    visit_inlines(blocks, &mut |inline| {
        if let Inline::Image {
            source: ImageSource::Remote { url, smaller },
            ..
        } = inline
        {
            if url.starts_with("http://") || url.starts_with("https://") {
                visit(url, smaller);
            }
        }
    });
}

pub(super) fn download_images(
    fetch: &mut Fetch,
    pages: &mut [&mut [Block]],
    only: Option<&HashSet<String>>,
) -> Result<()> {
    let mut wanted: Vec<(String, Vec<String>)> = vec![];
    let mut seen = HashSet::new();
    for blocks in pages.iter() {
        remote_images(blocks, |url, smaller| {
            if only.is_none_or(|only| only.contains(url))
                && !fetch.downloaded.contains_key(url)
                && seen.insert(url.to_string())
            {
                wanted.push((url.to_string(), smaller.to_vec()));
            }
        });
    }
    let scheduled: Vec<_> = wanted.iter().map(|(url, _)| url.clone()).collect();
    if !scheduled.is_empty() {
        fetch.progress.will_download_images(
            u32::try_from(scheduled.len()).map_err(|_| Error::new("Too many images to download"))?,
        );
        fetch.downloader.will_download(&scheduled);
    }

    let mut fetched = HashMap::new();
    super::jobs::run(
        wanted,
        fetch.jobs,
        &fetch.downloader,
        fetch.progress,
        |(url, smaller), downloader, observer, send| {
            let mut failure = None;
            for copy in std::iter::once(&url).chain(&smaller) {
                match download_image(downloader, copy) {
                    Ok((data, mime_type)) => {
                        observer.did_download(Download {
                            url: copy,
                            media_type: mime_type.to_str(),
                        });
                        let path = format!("{}/{}.{}", MEDIA_FOLDER, stable_name(copy), mime_type.extension());
                        send(Downloaded::Image(url, Asset { path, mime_type, data }));
                        return Ok(());
                    }
                    Err(error) => failure = Some(error),
                }
            }
            if let Some(error) = failure {
                if error.is_transient() {
                    send(Downloaded::Missing(Missing {
                        address: url.clone(),
                        kind: MissingKind::Image,
                        reason: error.cause.clone(),
                    }));
                }
                let expected_type = mime_type_for_asset_file_name(&url).unwrap_or(MimeType::JPEG);
                let download = Download {
                    url: &url,
                    media_type: expected_type.to_str(),
                };
                observer.did_fail(download, error.clone()).map_err(|_| error)?;
            }
            Ok(())
        },
        |result| match result {
            Downloaded::Image(url, asset) => {
                fetched.insert(url, asset);
            }
            Downloaded::Missing(item) => fetch.missing.push(item),
        },
    )?;
    if !fetched.is_empty() {
        let mut paths: HashSet<_> = fetch.assets.iter().map(|asset| asset.path.clone()).collect();
        for url in scheduled {
            if let Some(asset) = fetched.remove(&url) {
                fetch.downloaded.insert(url, asset.path.clone());
                if paths.insert(asset.path.clone()) {
                    fetch.assets.push(asset);
                }
            }
        }
    }
    for blocks in pages.iter_mut() {
        visit_inlines_mut(blocks, &mut |inline| {
            if let Inline::Image { source, .. } = inline {
                if let ImageSource::Remote { url, .. } = source {
                    if let Some(path) = fetch.downloaded.get(url.as_str()) {
                        *source = ImageSource::Asset { path: path.clone() };
                    }
                }
            }
        });
    }
    Ok(())
}

enum Downloaded {
    Image(String, Asset),
    Missing(Missing),
}

fn download_image(downloader: &dyn Downloader, url: &str) -> Result<(Vec<u8>, MimeType)> {
    let data = downloader.download_url_content(url)?;
    let mime_type = image_type_of(&data).ok_or_else(|| {
        rknit_api::contract::Error::new(format!(
            "{} is not a supported image format (PNG, JPEG, GIF, SVG, or WebP)",
            url
        ))
    })?;
    Ok((data, mime_type))
}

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
        let opening = String::from_utf8_lossy(&data[..data.len().min(2048)]);
        let opening = opening.trim_start_matches('\u{feff}').trim_start();
        let before_its_element = ["<?xml", "<!--", "<!DOCTYPE svg"]
            .iter()
            .any(|start| opening.starts_with(start));
        (opening.starts_with("<svg") || before_its_element && opening.contains("<svg")).then_some(MimeType::SVG)
    }
}

fn stable_name(url: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in url.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

fn mime_type_for_asset_file_name(url: &str) -> Option<MimeType> {
    let url = Url::parse(url).ok()?;
    let (_, extension) = url.path_segments()?.next_back()?.rsplit_once('.')?;
    MimeType::of_extension(extension)
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::web::WebSource;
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
            Ok(vec![0xFF, 0xD8, 0xFF, 0xE0])
        }
    }

    #[test]
    fn an_image_is_kept_as_the_site_gave_it_its_bytes_saying_its_type() {
        let webp = include_bytes!(concat!(
            env!("READKNIT_FIXTURES"),
            "/tutorials/",
            "https_media_tutorials_example_uploads_2024_03_pie_chart_webp"
        ));
        assert_eq!(image_type_of(webp), Some(MimeType::WEBP));
        assert_eq!(image_type_of(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(MimeType::JPEG));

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
        let mut fetch = WebSource::new(vec![], downloader).fetch(&observer);
        download_images(&mut fetch, &mut [&mut blocks], None).unwrap();
        assert_eq!(count.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(fetch.assets.len(), 1);
        assert_eq!(fetch.assets[0].mime_type, MimeType::JPEG);
        assert_eq!(
            fetch.assets[0].path,
            format!("Images/{}.jpg", stable_name("http://example.com/a.png"))
        );
        let shown = ImageSource::Asset {
            path: fetch.assets[0].path.clone(),
        };
        let mut sources = vec![];
        visit_inlines(&blocks, &mut |inline| {
            if let Inline::Image { source, .. } = inline {
                sources.push(source.clone());
            }
        });
        assert_eq!(sources, [shown.clone(), shown]);

        let mut later = vec![Block::paragraph(vec![image()])];
        download_images(&mut fetch, &mut [&mut later], None).unwrap();
        assert_eq!(count.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(fetch.assets.len(), 1);
    }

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
        fn will_download_pages(&self, _number_of_links: u32) {}
        fn will_download_images(&self, _number_of_images: u32) {}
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
            held: vec![
                "http://example.com/whole.png",
                "http://example.com/scaled-650.png",
                "http://example.com/scaled-480.png",
            ],
            failures: Default::default(),
        });
        let downloader: Arc<dyn Downloader> = copies.clone();
        let observer: Arc<dyn ProgressTracker> = copies.clone();
        let mut fetch = WebSource::new(vec![], downloader).fetch(&observer);
        download_images(&mut fetch, &mut [&mut blocks], None).unwrap();
        assert!(fetch.missing.is_empty());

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
        assert_eq!(fetch.assets.len(), 2);
        for (asset, source) in fetch.assets.iter().zip(&sources) {
            assert_eq!(
                source,
                &ImageSource::Asset {
                    path: asset.path.clone()
                }
            );
        }
        assert_eq!(*copies.failures.lock().unwrap(), ["http://example.com/gone.png"]);
    }
}
