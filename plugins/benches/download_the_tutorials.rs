#[path = "../../fixtures/test_sites.rs"]
#[allow(dead_code)]
mod test_sites;

use criterion::{criterion_group, criterion_main, Criterion};
use rknit_api::plugin::RendererPlugin;
use rknit_core::contract::{Disk, ProgressTracker, Source};
use rknit_core::ir::Details;
use rknit_core::web::sitemap::sitemap_from_html_str;
use rknit_core::web::WebSource;
use rknit_plugins::epub::{Epub, EpubPackage};
use std::sync::Arc;
use std::time::Duration;
use test_sites::{DownloaderFromLocalCache, SavedPagesAlone, SITEMAP_CONTAINER, TUTORIALS, TUTORIALS_URL};

fn criterion_benchmark(c: &mut Criterion) {
    c.bench_function("Download the tutorials", |b| {
        b.iter(|| {
            download_the_tutorials();
        })
    });
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(10).with_plots();
    targets = criterion_benchmark
}

criterion_main!(benches);

fn download_the_tutorials() {
    let urls = sitemap_from_html_str(SITEMAP_CONTAINER, TUTORIALS_URL);
    let downloader = Arc::new(DownloaderFromLocalCache {
        site: TUTORIALS,
        latency: Duration::from_millis(80),
    });
    let source = WebSource {
        follow_internal_links: true,
        ..WebSource::new(urls, downloader)
    };
    let observer: Arc<dyn ProgressTracker> = Arc::new(SavedPagesAlone);
    let mut document = source.read(&observer).expect("the saved tutorials are read");
    document.details = Details {
        title: "Tutorials".to_string(),
        author: "ReadKnit".to_string(),
        publisher: "ReadKnit".to_string(),
        lang_code: "En".to_string(),
        description: "None".to_string(),
    };
    let out = tempfile::TempDir::new().unwrap();
    let epub = Epub {
        package: EpubPackage {
            css: String::new(),
            cover: None,
        },
    };
    epub.render(&document, &(), &mut Disk::at(out.path()))
        .expect("the tutorials are written as an EPUB");
}
