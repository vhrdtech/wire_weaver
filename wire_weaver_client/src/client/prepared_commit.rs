use crate::client::pending::PendingWrite;
use crate::{Error, PreparedWrite, Promise};
use std::time::Duration;
use ww_si::origins::UnixMicros;

/// A commit (API-66): the device applies the `#[staged]` properties written at or under a path since the last
/// commit, see [Commander::prepare_commit](crate::Commander::prepare_commit) and the generated `commit_staged()`.
///
/// Every property's handler runs, whatever the ones before it answered. The first error is the commit's: a property's
/// own error type comes as [Error::RemoteError] with its bytes, for a commit can reach several.
#[must_use = "PreparedCommit does nothing, unless commit(), blocking_commit(), send() or commit_promise() is used"]
pub struct PreparedCommit(PreparedWrite<Error>);

impl PreparedCommit {
    /// `request` holds a `Commit`.
    pub(crate) fn new(request: PreparedWrite<Error>) -> Self {
        PreparedCommit(request)
    }

    /// Commit at the shared time `t`, see [PreparedWrite::at]: what was staged on several devices is applied on all
    /// of them at once.
    pub fn at(self, t: UnixMicros<u64>) -> Self {
        PreparedCommit(self.0.at(t))
    }

    /// The terms of a call through an API's local trait, see [PreparedWrite::with_call_context].
    pub fn with_call_context(self, cx: &wire_weaver::CallContext) -> Self {
        PreparedCommit(self.0.with_call_context(cx))
    }

    /// Send the commit at `priority`, see [PreparedWrite::priority].
    pub fn priority(self, priority: crate::Priority) -> Self {
        PreparedCommit(self.0.priority(priority))
    }

    /// [Self::priority] at [Priority::URGENT](crate::Priority::URGENT): sent and answered at once.
    pub fn urgent(self) -> Self {
        PreparedCommit(self.0.urgent())
    }

    /// Wait this long for the answer instead of the default timeout.
    pub fn with_timeout(self, timeout: Duration) -> Self {
        PreparedCommit(self.0.with_timeout(timeout))
    }

    /// Send the commit, await its answer (or timeout).
    pub async fn commit(self) -> Result<(), Error> {
        self.0.write().await
    }

    /// Send the commit, block the thread until its answer (or timeout).
    pub fn blocking_commit(self) -> Result<(), Error> {
        self.0.blocking_write()
    }

    /// Send the commit now and return its answer to await later.
    pub async fn send(self) -> Result<PendingWrite, Error> {
        self.0.send().await
    }

    /// Send the commit without waiting for an answer: the device sends none.
    pub async fn commit_forget(self) -> Result<(), Error> {
        self.0.write_forget().await
    }

    /// Blocking variant of [Self::commit_forget].
    pub fn blocking_commit_forget(self) -> Result<(), Error> {
        self.0.blocking_write_forget()
    }

    /// The commit as a [Promise] for an immediate mode UI. It is never tried again: what it would apply then may have
    /// been written since.
    #[must_use = "dropping a Promise cancels its commit"]
    pub fn commit_promise(self, name: &'static str) -> Promise<()> {
        self.0.write_promise_as(im_promise::Spec::command(name))
    }
}
