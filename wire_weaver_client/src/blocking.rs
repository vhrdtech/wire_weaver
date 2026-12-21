//! Work that reads files (snapshots, the cache, learned records) or waits on a thread, kept off an async runtime's
//! threads: a cold scan of `CARGO_HOME` or a slow disk would stop every task of the runtime meanwhile.

/// Runs `f` on tokio's blocking pool and gives its result; a panic in `f` goes on in the caller. Without a runtime
/// (a blocking variant driving the future with `block_on`), `f` runs in place: no runtime waits for it.
pub(crate) async fn off_runtime<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return f();
    };
    match runtime.spawn_blocking(f).await {
        Ok(done) => done,
        Err(e) => match e.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(_) => unreachable!(
                "a blocking task is cancelled only by its runtime shutting down, which drops the task awaiting it"
            ),
        },
    }
}
