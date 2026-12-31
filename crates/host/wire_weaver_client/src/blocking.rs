//! Work that reads files (snapshots, the cache, learned records) or waits on a thread, kept off an async runtime's
//! threads: a cold scan of `CARGO_HOME` or a slow disk would stop every task of the runtime meanwhile.

/// Runs `f` on tokio's blocking pool and gives its result; a panic in `f` goes on in the caller. Without a runtime
/// (a blocking variant driving the future with `block_on`), `f` runs in place: no runtime waits for it. So it does in
/// a browser page, which has no other thread and no files to wait for.
pub(crate) async fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    #[cfg(target_arch = "wasm32")]
    return f();
    #[cfg(not(target_arch = "wasm32"))]
    on_pool(f).await
}

#[cfg(not(target_arch = "wasm32"))]
async fn on_pool<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return f();
    };
    match runtime.spawn_blocking(f).await {
        Ok(done) => done,
        Err(e) => match e.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            // cancelled: the runtime shuts down. It drops the task that waits here, but may still poll it before that
            Err(_) => std::future::pending().await,
        },
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Waker};

    use super::*;

    /// A runtime that shuts down may poll a task once more, and cancels the work that the task starts then.
    #[test]
    fn work_for_a_runtime_that_shuts_down_does_not_panic() {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        let handle = runtime.handle().clone();
        runtime.shutdown_background();
        let _entered = handle.enter();
        let mut wait = pin!(off_runtime(|| ()));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
    }
}
