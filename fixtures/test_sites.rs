use rknit_api::contract::{Download, Error, ErrorCode, ProgressTracker, Result};
use rknit_sources::web::{Downloader, UrlDesc};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

pub const TUTORIALS: &str = "tutorials";

pub const TUTORIALS_URL: &str = "https://www.tutorials.example/";

pub const SITEMAP_CONTAINER: &str = r##"<div class="picked">
  <ul>
    <li><a href="/3101-building-a-metronome-with-combine">Building a Metronome with Combine</a></li>
    <li><a href="/3102-a-tree-of-recipes-in-swift">A Tree of Recipes in Swift</a></li>
    <li><a href="/3103-pinning-a-server-certificate">Pinning a Server Certificate</a></li>
    <li><a href="/3104-a-document-based-sketchbook">A Document-Based Sketchbook</a></li>
    <li><a href="/3105-reading-receipts-with-vision">Reading Receipts with Vision</a></li>
  </ul>
</div>"##;

pub const TUTORIALS_ARCHIVE: &str = "tutorials/archive.html";

pub const WEBP_TUTORIAL: &str = "https://www.tutorials.example/3110-drawing-a-pie-chart";
pub const WEBP_PICTURE: &str = "https://media.tutorials.example/uploads/2024/03/pie-chart.webp";

pub const HANDBOOK: &str = "handbook";

pub const HANDBOOK_URL: &str = "https://handbook.example/book/";

pub const HANDBOOK_CHAPTERS: [&str; 8] = [
    "ch04-00-understanding-tallies.html",
    "ch04-01-what-is-a-tally.html",
    "ch04-02-counting-and-borrowing.html",
    "ch04-03-windows.html",
    "ch05-03-method-syntax.html",
    "ch08-02-labels.html",
    "ch10-03-lifetimes.html",
    "ch15-02-merging.html",
];

pub fn handbook_urls() -> Vec<UrlDesc> {
    HANDBOOK_CHAPTERS
        .iter()
        .map(|chapter| UrlDesc {
            url: format!("{}{}", HANDBOOK_URL, chapter),
            ..Default::default()
        })
        .collect()
}

pub const FORMULAS: &str = "formulas";
pub const MATHJAX_4_NOTE: &str = "https://notes.example/posts/splitting-a-batch";

pub fn saved_file(path: &str) -> String {
    let path = PathBuf::from(env!("READKNIT_FIXTURES")).join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("No saved file {:?}: {}", path, e))
}

pub fn saved_page(site: &str, url: &str) -> String {
    saved_file(format!("{}/{}.html", site, caching_file_name_for_url(url)).as_str())
}

fn caching_file_name_for_url(url: &str) -> String {
    url.replace("://", "_").replace(['.', '-', '/'], "_")
}

pub struct DownloaderFromLocalCache {
    pub site: &'static str,
    pub latency: Duration,
}

impl DownloaderFromLocalCache {
    fn path(&self, name: String) -> PathBuf {
        PathBuf::from(env!("READKNIT_FIXTURES")).join(self.site).join(name)
    }

    fn page_path(&self, url: &str) -> PathBuf {
        self.path(format!("{}.html", caching_file_name_for_url(url)))
    }
}

impl Downloader for DownloaderFromLocalCache {
    fn download_url_content_as_string(&self, url: &str) -> Result<String> {
        thread::sleep(self.latency);
        std::fs::read_to_string(self.page_path(url))
            .map_err(|e| Error::with_details(format!("No saved page for {}: {}", url, e), ErrorCode::ContentNotFound))
    }

    fn download_url_content(&self, url: &str) -> Result<Vec<u8>> {
        thread::sleep(self.latency * 3 / 2);
        std::fs::read(self.path(caching_file_name_for_url(url)))
            .map_err(|e| Error::new(format!("No saved file for {}: {}", url, e)))
    }
}

pub struct SavedPagesAlone;

impl ProgressTracker for SavedPagesAlone {
    fn did_download(&self, _download: Download) {}

    fn did_fail(&self, download: Download, error: Error) -> Result<()> {
        if download.is_page() && error.code == ErrorCode::ContentNotFound {
            Ok(())
        } else {
            Err(error)
        }
    }

    fn will_download_pages(&self, _count: u16) {}

    fn will_download_images(&self, _count: u16) {}
}

pub fn assert_valid_epub(epub_path: &Path) {
    let output = std::process::Command::new("epubcheck")
        .arg(epub_path)
        .output()
        .expect("epubcheck must be installed to run this test: brew install epubcheck");
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let findings: Vec<&str> = report
        .lines()
        .filter(|line| line.starts_with("ERROR") || line.starts_with("FATAL") || line.starts_with("WARNING"))
        .collect();
    assert!(
        output.status.success() && findings.is_empty(),
        "epubcheck: {} findings\n{}",
        findings.len(),
        findings.iter().take(40).cloned().collect::<Vec<_>>().join("\n")
    );
}
