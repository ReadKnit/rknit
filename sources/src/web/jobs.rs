//! Runs download tasks concurrently on a thread pool, or synchronously on
//! single-threaded targets (WebAssembly).

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Jobs(threadpool::ThreadPool);

#[cfg(not(target_arch = "wasm32"))]
impl Jobs {
    /// Creates a thread pool with `count` worker threads (minimum 1).
    pub(crate) fn new(count: usize) -> Jobs {
        Jobs(threadpool::ThreadPool::new(count.max(1)))
    }

    pub(crate) fn run(&self, job: impl FnOnce() + Send + 'static) {
        self.0.execute(job)
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) struct Jobs;

#[cfg(target_arch = "wasm32")]
impl Jobs {
    pub(crate) fn new(_count: usize) -> Jobs {
        Jobs
    }

    /// Runs `job` before returning.
    pub(crate) fn run(&self, job: impl FnOnce() + Send + 'static) {
        job()
    }
}
