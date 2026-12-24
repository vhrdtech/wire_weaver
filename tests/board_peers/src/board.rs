//! The board under test: it answers the API, and calls the other board.

use board_peers_api::{BLOCK_LEN_MAX, BoardId, MeasureError, NODE_FULL_GID, Reading};
use embassy_futures::select::{Either, select};
use wire_weaver::prelude::*;
use wire_weaver::shrink_wrap::Error as ShrinkWrapError;
use wire_weaver::ww_version::{FullVersion, WireVersion};
use wire_weaver::{CallContext, EventQueue, ReplyTo, WireWeaverAsyncApiBackend};
use ww_client_server::ResourceIndex;
use ww_device::chorus::NoChorus;
use ww_device::link::SessionKey;
use ww_device::peers::PeerCalls;
use ww_device::timed::NoTimed;
use ww_device::{Clock, MessageRx, MessageTx, Server};

use board_sim::tasks::Mailbox;

/// The generated client.
pub mod client {
    wire_weaver::ww_codegen!(
        board_peers_api :: Node for Other,
        client = "embedded", use_async = true,
    );
}
pub use client::{Other, SLOT_LEN};

/// The same with slots too short for some of the calls.
pub mod small_client {
    wire_weaver::ww_codegen!(
        board_peers_api :: Node for Small,
        client = "embedded", use_async = true, slot_len = 20,
    );
}

pub mod api_impl {
    wire_weaver::ww_codegen!(
        board_peers_api :: Node for super::Board,
        server = true, no_alloc = true, use_async = true,
        method_model = "later=deferred, ask_other=deferred, _=immediate",
        property_model = "_=get_set",
    );
}

/// A question to answer later.
pub type Question = (ReplyTo, Reading);

/// Why the reading 4999 mV is refused: longer than a small slot.
const WRONG_STATE: &str = "the converter is being calibrated against its reference";

pub struct Board {
    pub id: u8,
    greeting: String,
    block: Vec<u8>,
    limit: Reading,
    /// What `later` was asked.
    pub later: Mailbox<Question>,
    /// What `ask_other` was asked.
    pub to_ask: Mailbox<Question>,
    /// Has `whoami` call the other board first, against the rule.
    pub on_whoami: Option<Box<dyn AskInside>>,
}

/// A call made in a handler.
pub trait AskInside {
    fn ask(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + '_>>;
}

impl Board {
    pub fn new(id: u8) -> Self {
        Self {
            id,
            greeting: String::new(),
            block: vec![],
            limit: Reading::new(3300),
            later: Mailbox::new(),
            to_ask: Mailbox::new(),
            on_whoami: None,
        }
    }

    fn valid_indices_root_channel(&mut self) -> ValidIndices<'_> {
        ValidIndices::range_u32(0..2)
    }

    async fn whoami(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<BoardId> {
        if let Some(inside) = &self.on_whoami {
            inside.ask().await;
        }
        Ready(BoardId(self.id))
    }

    async fn greet(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        name: MaxLen<&'_ str, 16>,
    ) -> RpcResult<MaxLen<&'_ str, 32>> {
        self.greeting = format!("{} from {}", *name, self.id);
        Ready(MaxLen::new_unchecked(&self.greeting))
    }

    async fn measure(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        at: Reading,
    ) -> RpcResult<Result<Reading, wire_weaver::Error<'_, MeasureError>>> {
        Ready(if at == Reading::new(0) {
            Err(CommonError::Busy.into())
        } else if at == Reading::new(4999) {
            Err(CommonError::WrongState {
                reason: Detail::text(WRONG_STATE),
            }
            .into())
        } else if at > Reading::new(5000) {
            Err(MeasureError::TooHigh.into())
        } else {
            Ok(at)
        })
    }

    async fn echo(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        data: MaxLen<RefVec<'_, u8>, BLOCK_LEN_MAX>,
    ) -> RpcResult<MaxLen<RefVec<'_, u8>, BLOCK_LEN_MAX>> {
        self.block = data.as_slice().to_vec();
        Ready(MaxLen::new_unchecked(RefVec::new_bytes(&self.block)))
    }

    async fn later(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        at: Reading,
    ) -> RpcResult<Reading> {
        self.later.push((cx.reply_to().expect("a call"), at));
        Deferred
    }

    // --8<-- [start:deferred]
    /// Only hands the question on: the loop that runs this handler would have to send the call too.
    async fn ask_other(
        &mut self,
        cx: &mut Context<'_, impl EventOut>,
        at: Reading,
    ) -> RpcResult<Reading> {
        if let Some(reply_to) = cx.reply_to() {
            self.to_ask.push((reply_to, at));
        }
        Deferred
    }
    // --8<-- [end:deferred]

    async fn self_test(&mut self, _cx: &mut Context<'_, impl EventOut>) -> RpcResult<bool> {
        Ready(true)
    }

    async fn get_limit(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
    ) -> GetResult<Reading, CommonError<'_>> {
        Value(self.limit)
    }

    async fn set_limit(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        value: Reading,
    ) -> SetResult<CommonError<'_>> {
        self.limit = value;
        Set
    }

    async fn channel_name(
        &mut self,
        _cx: &mut Context<'_, impl EventOut>,
        index: [ResourceIndex; 1],
    ) -> RpcResult<MaxLen<&'_ str, 8>> {
        Ready(MaxLen::new_unchecked(
            ["OUT A", "OUT B"][index[0].get().0 as usize],
        ))
    }
}

impl WireWeaverAsyncApiBackend for Board {
    type Medium = ();
    type Lock = wire_weaver::CriticalSectionRawMutex;

    async fn process_bytes<'a>(
        &mut self,
        origin: &CallContext,
        out: &mut EventQueue<'_, Self::Lock>,
        medium: (),
        data: &[u8],
        scratch: &'a mut [u8],
    ) -> Result<&'a [u8], ShrinkWrapError> {
        self.process_request_from(origin, data, scratch, out, medium)
            .await
    }

    fn version(&self) -> FullVersion<'_> {
        NODE_FULL_GID
    }
}

/// The link of a board of the wire version `wire`.
pub fn link_config(wire: WireVersion) -> ww_device::LinkConfig<'static> {
    ww_device::LinkConfig::new(
        NODE_FULL_GID,
        wire,
        api_impl::api_hash(),
        api_impl::image_facts(),
        ww_client_server::COMPACT_VERSION,
    )
}

/// Different for each call, as random bits are.
pub fn token() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0x0123_4567_89ab_cdef);
    NEXT.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
}

/// The loop of a board: serves, calls its peers, and sends the answers that come later.
pub async fn serve<Tx, Rx, C, P>(
    mut server: Server<'_, Tx, Rx, C, (), 1, NoTimed, NoChorus, P>,
    mut board: Board,
    answers: Mailbox<Question>,
) where
    Tx: MessageTx<Key = Rx::Key>,
    Rx: MessageRx<Key: SessionKey>,
    C: Clock,
    P: PeerCalls<Tx::Key, Tx::PeerState>,
{
    loop {
        match select(server.wait(), answers.take()).await {
            Either::First(ready) => {
                server.handle(ready, &mut board).await;
            }
            Either::Second((reply_to, value)) => {
                let mut out = server.sink();
                // both deferred methods answer with a reading: the reply says which call it is for
                _ = Board::later_send_return(&mut out, reply_to, value).await;
            }
        }
    }
}

// --8<-- [start:ask_other]
/// The task behind `ask_other`: calls the other board, then answers through the loop.
pub async fn ask_other<C: Clock + Sync>(
    other: Other<'_, C>,
    questions: Mailbox<Question>,
    answers: Mailbox<Question>,
) {
    loop {
        let (reply_to, at) = questions.take().await;
        if let Ok(value) = other.measure(at).call().await {
            answers.push((reply_to, value));
        }
    }
}
// --8<-- [end:ask_other]
