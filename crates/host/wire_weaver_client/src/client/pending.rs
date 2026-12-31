//! What a sent request's caller awaits: whether the device keeps it until its time (API-66), a write's answer.

use crate::client::keyed::KeyCaches;
use crate::client::prepared_call::check_error_list;
use crate::error_list::ErrorList;
use crate::event_loop::rx_dispatcher::ResponseReceiver;
use crate::{Error, OutcomeError};
use tokio::sync::oneshot;

/// Whether the device keeps a timed request until its time.
pub(crate) struct QueuedAnswer {
    /// Cleared once it is known.
    rx: Option<oneshot::Receiver<()>>,
    queued: bool,
}

impl QueuedAnswer {
    pub(crate) fn new(rx: oneshot::Receiver<()>) -> Self {
        QueuedAnswer {
            rx: Some(rx),
            queued: false,
        }
    }

    /// `false` once the request is answered (or failed) without having waited. Cancel-safe.
    pub(crate) async fn wait(&mut self) -> bool {
        if let Some(rx) = &mut self.rx {
            self.queued = rx.await.is_ok();
            self.rx = None;
        }
        self.queued
    }
}

/// A write or a commit whose request is sent, its answer not awaited yet: see
/// [PreparedWrite::send](crate::PreparedWrite::send), [PreparedCommit::send](crate::PreparedCommit::send).
#[must_use = "the answer is lost unless awaited with done()"]
pub struct PendingWrite<E = Error> {
    pub(crate) done_rx: ResponseReceiver,
    pub(crate) queued: QueuedAnswer,
    pub(crate) keys: KeyCaches,
    /// The keyed arrays' elements on its path: one the device refuses is forgotten (CLT-72)
    pub(crate) keyed: Vec<(usize, u32)>,
    pub(crate) resource: &'static str,
    pub(crate) error_list: Option<ErrorList<E>>,
}

impl<E: OutcomeError> PendingWrite<E> {
    /// Wait until the device keeps a request sent with `at` until its time. `false`: it has its answer already,
    /// refused or run at once.
    pub async fn queued(&mut self) -> bool {
        self.queued.wait().await
    }

    /// Await the answer (or the timeout given when the write was prepared).
    pub async fn done(self) -> Result<(), E> {
        let answer = match self.done_rx.await {
            Ok(answer) => answer,
            Err(_) => Err(Error::RxDispatcherNotRunning),
        };
        self.keys.answered(&self.keyed, &answer);
        let result = answer
            .map(|_written| ())
            .map_err(|e| E::from_client(e, self.resource));
        check_error_list(result, self.error_list.as_ref(), self.resource)
    }
}

#[cfg(test)]
mod tests {
    use crate::event_loop::command::Command;
    use crate::{Commander, Error};
    use tokio::sync::mpsc;
    use wire_weaver::shrink_wrap::DeserializeShrinkWrapOwned;
    use wire_weaver::shrink_wrap::tail_bytes::TailBytesOwned;
    use ww_client_server::{PathKind, RequestKindOwned, RequestOwned};
    use ww_si::origins::UnixMicros;

    /// The next request, streams registered on the way; its answer is lost.
    async fn sent(rx: &mut mpsc::Receiver<Command>) -> RequestKindOwned {
        loop {
            match rx.recv().await.expect("a Commander is there") {
                Command::SendMessage { bytes, .. } => {
                    break RequestOwned::from_ww_bytes_owned(&bytes).unwrap().kind;
                }
                Command::OnStreamEvent { registered_tx, .. } => registered_tx.send(()).unwrap(),
                _ => panic!("neither a request nor a stream"),
            }
        }
    }

    #[tokio::test]
    async fn only_what_the_caller_asked_for_waits() {
        let (tx, mut rx) = mpsc::channel(8);
        let t = UnixMicros::from_raw(1);
        let cmd = Commander::new(tx).at(t);
        let root = || PathKind::absolute(&[]);

        cmd.prepare_commit(root()).commit_forget().await.unwrap();
        let RequestKindOwned::At { t: at, kind } = sent(&mut rx).await else {
            panic!("the commit has no time");
        };
        assert_eq!(at, t);
        assert!(matches!(*kind, RequestKindOwned::Commit), "{kind:?}");

        // an item of a stream goes as it comes
        let item = async {
            let mut sink = cmd.prepare_sink::<TailBytesOwned>(root()).await.unwrap();
            sink.send_owned(TailBytesOwned(vec![1])).await.unwrap();
        };
        let ((), item) = tokio::join!(item, sent(&mut rx));
        assert!(matches!(item, RequestKindOwned::Write { .. }), "{item:?}");

        // a key's index is asked now, to send the write it is for in time
        let keyed = cmd.keyed(root(), 0).unwrap();
        let asked = keyed.index_of_with(vec![1], Ok(vec![]), |_| Ok(None));
        let (index, asked) = tokio::join!(asked, sent(&mut rx));
        assert!(matches!(index, Err(Error::RxDispatcherNotRunning)));
        assert!(matches!(asked, RequestKindOwned::Call { .. }), "{asked:?}");
    }
}
