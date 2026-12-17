#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Jobs(threadpool::ThreadPool);

#[cfg(not(target_arch = "wasm32"))]
impl Jobs {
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

    pub(crate) fn run(&self, job: impl FnOnce() + Send + 'static) {
        job()
    }
}
