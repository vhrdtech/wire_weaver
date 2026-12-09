//! Counted and reliable streams through the local traits (CLT-77): [LocalFeed] implements [Feed], a plain
//! implementation keeping every change so that a resume replays them, [server::Server] forwards to it
//! (`serve_trait`), [client::Client] implements [Feed] too.

use futures_lite::{StreamExt, stream};
use serve_trait_feed_api::{Change, Feed, FeedError, Job, Step};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;
use wire_weaver::CallContext;
use wire_weaver::call::{Error, ItemStream, item_stream};
use wire_weaver::shrink_wrap::MaxLen;
use wire_weaver::stream::{Cursor, Positioned, Run, Session};
use wire_weaver::ww_api::ww_error::CommonError;

use super::locked;

/// The session of the feed's positions: one for its whole life, it keeps every change.
pub const SESSION: u32 = 7;

/// Steps of every job.
pub const STEPS: u8 = 3;

/// The feed: every change, its position the index.
pub struct LocalFeed {
    changes: Arc<Mutex<Vec<Change>>>,
    /// How many changes there are, for the streams waiting for the next one.
    count: watch::Sender<u64>,
}

impl Default for LocalFeed {
    fn default() -> Self {
        LocalFeed {
            changes: Arc::default(),
            count: watch::Sender::new(0),
        }
    }
}

impl LocalFeed {
    /// Add `change` at the next position.
    pub fn push(&self, change: Change) {
        let mut changes = locked(&self.changes);
        changes.push(change);
        self.count.send_replace(changes.len() as u64);
    }

    /// The changes of `session` from where it starts: the kept ones as backfill up to `live_from`, then each new one.
    fn from(&self, session: Session) -> ItemStream<Positioned<Change>> {
        let start = session.resume_from.unwrap_or(session.live_from);
        let live_from = session.live_from;
        let backfill = session.resume_from.is_some_and(|from| from < live_from);
        let state = (
            self.changes.clone(),
            self.count.subscribe(),
            start,
            !backfill,
        );
        let items = stream::unfold(state, move |(changes, mut count, pos, live)| async move {
            if !live && pos == live_from {
                return Some((Ok(Positioned::BackfillDone), (changes, count, pos, true)));
            }
            loop {
                let change = locked(&changes).get(pos as usize).copied();
                if let Some(change) = change {
                    let run = if pos < live_from {
                        Run::Backfill
                    } else {
                        Run::Live
                    };
                    let item = Positioned::Item {
                        pos,
                        units: 1,
                        t: None,
                        clock_epoch: None,
                        run,
                        value: change,
                    };
                    return Some((Ok(item), (changes, count, pos + 1, live)));
                }
                count.changed().await.ok()?;
            }
        });
        item_stream(stream::once(Ok(Positioned::Session(session))).chain(items))
    }
}

/// The steps of a job from `from`, those before `live_from` as backfill, after `session`.
fn steps(session: Session) -> ItemStream<Positioned<Step>> {
    let from = session.resume_from.unwrap_or(session.live_from);
    let live_from = session.live_from;
    let items = (from..u64::from(STEPS)).map(move |pos| {
        let run = if pos < live_from {
            Run::Backfill
        } else {
            Run::Live
        };
        let step = u8::try_from(pos).expect("below STEPS");
        Ok(Positioned::Item {
            pos,
            units: 1,
            t: None,
            clock_epoch: None,
            run,
            value: Step(step),
        })
    });
    item_stream(stream::once(Ok(Positioned::Session(session))).chain(stream::iter(items)))
}

/// A cursor of another session than the feed's: nothing kept for it.
fn no_session() -> Error {
    let reason = MaxLen::new_unchecked("no such session");
    Error::common(CommonError::WrongState { reason }.make_owned())
}

impl Feed for LocalFeed {
    // --8<-- [start:resume]
    async fn changes(&self, _cx: &CallContext) -> Result<ItemStream<Positioned<Change>>, Error> {
        let live_from = locked(&self.changes).len() as u64;
        Ok(self.from(Session::new(SESSION, live_from)))
    }

    async fn changes_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Change>>, Error> {
        let live_from = locked(&self.changes).len() as u64;
        if cursor.session != SESSION || cursor.pos > live_from {
            return Err(no_session());
        }
        Ok(self.from(Session {
            session: SESSION,
            oldest: 0,
            live_from,
            resume_from: Some(cursor.pos),
            ended: None,
        }))
    }
    // --8<-- [end:resume]

    async fn progress(
        &self,
        _cx: &CallContext,
        job: Job,
    ) -> Result<Result<(Job, ItemStream<Positioned<Step>>), FeedError>, Error> {
        if job.0 == 0 {
            return Ok(Err(FeedError::NoSuchJob));
        }
        Ok(Ok((job, steps(Session::new(u32::from(job.0), 0)))))
    }

    async fn progress_resume(
        &self,
        _cx: &CallContext,
        cursor: Cursor,
    ) -> Result<ItemStream<Positioned<Step>>, Error> {
        if cursor.session == 0 || cursor.pos > u64::from(STEPS) {
            return Err(no_session());
        }
        Ok(steps(Session {
            session: cursor.session,
            oldest: 0,
            live_from: u64::from(STEPS),
            resume_from: Some(cursor.pos),
            ended: None,
        }))
    }
}

/// The server: every handler generated, forwarding to the shared [LocalFeed].
pub mod server {
    use super::LocalFeed;
    use std::sync::Arc;
    use wire_weaver_server::{Backend, Connection, Pumps, Serves};

    /// The longest message, the in-process listener's.
    pub const MESSAGE_LEN: usize = 4096;

    /// One connection's server.
    pub struct Server {
        feed: Arc<LocalFeed>,
        pumps: Pumps,
    }

    impl Server {
        /// The server of `connection`, forwarding to `feed`.
        pub fn new(feed: Arc<LocalFeed>, connection: &Connection) -> Self {
            Server {
                feed,
                pumps: connection.pumps.clone(),
            }
        }
    }

    impl Serves for Server {
        type Service = LocalFeed;
        type Pumps = Pumps;

        fn service(&self) -> &LocalFeed {
            &self.feed
        }

        fn pumps(&self) -> &Pumps {
            &self.pumps
        }
    }

    impl Backend for Server {}

    /// What a client checks in link setup.
    pub fn link_config() -> ww_device::LinkConfig<'static> {
        ww_device::LinkConfig::new(
            serve_trait_feed_api::FEED_API_FULL_GID,
            serve_trait_feed_api::FEED_API_WIRE_VERSION,
            api_impl::api_hash(),
            api_impl::image_facts(),
            ww_client_server::COMPACT_VERSION,
        )
    }

    pub mod api_impl {
        wire_weaver::ww_codegen!(
            serve_trait_feed_api :: FeedApi for super::Server,
            server = true,
            serve_trait = "serve_trait_feed_api::Feed",
        );
    }
}

/// The generated client, implementing [Feed].
pub mod client {
    use wire_weaver_client::{ClientConfig, Commander, WwClient};

    pub struct Client {
        pub cmd: Commander,
    }

    impl WwClient for Client {
        fn default_config() -> ClientConfig {
            ClientConfig::default()
        }

        fn try_from_cmd(cmd: Commander) -> Result<Self, wire_weaver_client::Error> {
            Ok(Self { cmd })
        }
    }

    mod api_client {
        wire_weaver::ww_codegen!(
            serve_trait_feed_api :: FeedApi for super::Client,
            client = "std_client",
            impl_local_trait = "serve_trait_feed_api::Feed",
        );
    }
}
