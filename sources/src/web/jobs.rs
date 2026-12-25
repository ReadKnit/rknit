use super::Downloader;
use rknit_api::contract::{Error, ProgressTracker, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;

// Deliver results on the calling thread as they arrive, including during
// scheduling. WebAssembly runs each job inline.
pub(super) fn run<T: Send + 'static, U: Send + 'static>(
    items: Vec<T>,
    _jobs: usize,
    downloader: &Arc<dyn Downloader>,
    progress: &Arc<dyn ProgressTracker>,
    work: impl Fn(T, &dyn Downloader, &dyn ProgressTracker, &dyn Fn(U)) -> Result<()> + Copy + Send + 'static,
    mut receive: impl FnMut(U),
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let (sender, receiver) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(not(target_arch = "wasm32"))]
    let pool = threadpool::ThreadPool::new(_jobs.clamp(1, items.len()));
    for item in items {
        let sender = sender.clone();
        let stop = stop.clone();
        let downloader = downloader.clone();
        let progress = progress.clone();
        let job = move || {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let result = if progress.is_cancelled() {
                Err(Error::cancelled())
            } else {
                work(item, downloader.as_ref(), progress.as_ref(), &|message| {
                    let _ = sender.send(Ok(message));
                })
            };
            if let Err(error) = result {
                stop.store(true, Ordering::Relaxed);
                let _ = sender.send(Err(error));
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        pool.execute(job);
        #[cfg(target_arch = "wasm32")]
        job();
        for result in receiver.try_iter() {
            receive(result?);
        }
    }
    drop(sender);
    for result in receiver {
        receive(result?);
    }
    Ok(())
}
